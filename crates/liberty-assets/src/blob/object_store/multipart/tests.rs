use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use liberty_core::Sha256Hex;

use super::after_abort;
use crate::blob::{BlobError, BlobKey};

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
