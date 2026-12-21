use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use ::object_store::memory::InMemory;
use ::object_store::path::Path;
use ::object_store::{ObjectStore, ObjectStoreExt as _};
use bytes::Bytes;
use futures_util::StreamExt as _;
use futures_util::stream::{self, BoxStream};
use liberty_core::Sha256Hex;

use super::super::aborts::DetachedAborts;
use super::{PART_SIZE, after_abort, first_part, put_stream};
use crate::blob::{BlobError, BlobKey, Stored};

/// Log lines written by `tracing`, kept for the assertion.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        let bytes = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        String::from_utf8(bytes).expect("UTF-8 log")
    }
}

impl io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn key() -> BlobKey {
    BlobKey::blob(&Sha256Hex::from_bytes([0xab; 32]))
}

#[test]
fn a_failed_abort_keeps_the_first_error_and_logs_the_second() {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let returned = tracing::subscriber::with_default(subscriber, || {
        after_abort(
            &key(),
            BlobError::TooLarge { limit: 7 },
            Err(::object_store::Error::Generic {
                store: "test",
                source: "the abort request timed out".into(),
            }),
        )
    });
    assert!(
        matches!(returned, BlobError::TooLarge { limit: 7 }),
        "{returned:?}"
    );
    let log = captured.text();
    assert!(log.contains("the abort request timed out"), "{log}");
    assert!(log.contains("larger than 7 bytes"), "{log}");
}

#[test]
fn a_successful_abort_returns_the_first_error() {
    let returned = after_abort(&key(), BlobError::TooLarge { limit: 7 }, Ok(()));
    assert!(matches!(returned, BlobError::TooLarge { limit: 7 }));
}

/// `body` as a client sends it in chunks of `size` bytes, each its own
/// allocation.
fn chunked(body: &[u8], size: usize) -> BoxStream<'_, Result<Bytes, BlobError>> {
    let chunks = body.chunks(size);
    stream::iter(chunks.map(|chunk| Ok(Bytes::copy_from_slice(chunk)))).boxed()
}

/// A handle per chunk costs more than a tiny chunk: a part of 1-byte
/// chunks must hold blocks, not handles.
#[tokio::test]
async fn tiny_chunks_are_buffered_as_blocks() {
    let body = vec![7; 100_000];
    let (part, overflow) = first_part(&mut chunked(&body, 1)).await.unwrap();
    assert!(overflow.is_none());
    let part = part.freeze();
    let blocks = part.as_ref().len();
    assert!(blocks <= 100_000 / 4096, "{blocks} blocks");
    assert_eq!(part.into_iter().flatten().collect::<Vec<u8>>(), body);
}

#[tokio::test]
async fn a_body_of_mixed_chunk_sizes_is_stored_whole() {
    let body: Vec<u8> = (0..=250).cycle().take(2 * PART_SIZE + 12_345).collect();
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let path = Path::from("mixed");
    let (small, large) = body.split_at(PART_SIZE + 77);
    let chunks = chunked(small, 100).chain(chunked(large, 70_000)).boxed();
    let stored = put_stream(&store, &DetachedAborts::new(1), &key(), &path, chunks)
        .await
        .unwrap();
    let bytes = body.len() as u64;
    assert_eq!(stored, Stored::Multipart { bytes, parts: 3 });
    let read = store.get(&path).await.unwrap().bytes().await.unwrap();
    assert!(read == body, "the stored bytes differ");
}
