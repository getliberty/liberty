//! Streaming export archive reader: one blocking reader thread feeding a
//! cancellable bounded queue ([`ArchiveReader`]), backed by the shared
//! synchronous streaming engine ([`read_archive_sync`]).
//!
//! Supports `.tar.gz`/`.tgz` (detected by gzip magic bytes), plain `.tar`,
//! extracted export directories, and bare `.ndjson` files with zero extraction
//! to disk, non-blocking `fstat`-verified opens (FIFOs/devices refused without
//! hanging), and `O(line + chunk)` memory independent of archive size.

use std::fs::{File, Metadata};
use std::io::{Cursor, Read};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use liberty_core::ImportLimits;
use rustix::fs::{Mode, OFlags};

use super::channel::{
    ASSET_CHUNK_CHANNEL_CAPACITY, ActiveBodySlot, BoundedQueue, ChannelSink, QueuedEntry,
};
use super::directory::read_directory;
use super::entry::{ArchiveEntry, ArchiveSink, RawSink, SectionSink};
use super::limits::{CancelReader, GzipRatioReader, RatioGuard};
use super::tar::{
    ASSET_CHUNK_BYTES, is_gzip_magic, is_tar_header, peek_bytes, read_ndjson_stream,
    read_tar_stream,
};
use crate::{Error, Result};

/// The most bytes of one asset body between the reader thread and the
/// upload: its queue of chunks.
pub(crate) const ASSET_BODY_BYTES: u64 = (ASSET_CHUNK_CHANNEL_CAPACITY * ASSET_CHUNK_BYTES) as u64;

/// Bounded queue capacity for top-level archive entries (backpressure; the
/// queue is also bounded by `ImportLimits::pipeline_bytes`).
const ENTRY_CHANNEL_CAPACITY: usize = 64;

/// Streaming reader over a `sanity dataset export` archive (`.tar.gz`, `.tar`,
/// extracted directory, or bare `.ndjson`).
///
/// Runs on one dedicated blocking thread and yields typed [`ArchiveEntry`]
/// items over a cancellable bounded queue. Dropping `ArchiveReader` while an
/// [`AssetBody`](super::AssetBody) is still alive cancels promptly without
/// deadlocking.
#[derive(Debug)]
pub struct ArchiveReader {
    pub(crate) limits: ImportLimits,
    queue: Arc<BoundedQueue<QueuedEntry>>,
    active_body: ActiveBodySlot,
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<Option<Error>>>,
}

impl ArchiveReader {
    /// Opens a filesystem path: a `.tar.gz`/`.tgz`/`.tar` archive, an extracted
    /// export directory, or a bare `.ndjson` file.
    ///
    /// Opens with `O_NONBLOCK | O_CLOEXEC | O_NOCTTY` and checks `fstat` on the
    /// opened descriptor so FIFOs, sockets and devices are refused immediately
    /// without hanging or TOCTOU races. Follows a top-level symlink explicitly
    /// passed on the CLI while strictly refusing symlinks inside directories
    /// and tarballs.
    pub fn open(path: impl AsRef<Path>, limits: ImportLimits) -> Result<Self> {
        let path = path.as_ref();
        let (file, meta) = Self::open_descriptor(path)?;
        if meta.is_dir() {
            let dir_fd = OwnedFd::from(file);
            return Ok(Self::spawn(limits, move |cancel, sink| {
                read_directory(dir_fd, limits, &cancel, sink)
            }));
        }
        if meta.is_file() {
            return Ok(Self::from_reader(file, limits));
        }
        Err(Error::UnsupportedEntryType {
            name: path.display().to_string(),
            kind: "special file (FIFO, socket or device)".to_owned(),
        })
    }

    /// One regular NDJSON file with no archive sniffing or expansion.
    pub(crate) fn open_ndjson(path: &Path, limits: ImportLimits) -> Result<Self> {
        let (file, meta) = Self::open_descriptor(path)?;
        if !meta.is_file() {
            return Err(Error::UnsupportedEntryType {
                name: path.display().to_string(),
                kind: "expected a regular NDJSON file".to_owned(),
            });
        }
        Ok(Self::spawn(limits, move |cancel, sink| {
            let reader = CancelReader::new(file, Arc::clone(&cancel));
            read_ndjson_stream(reader, limits.max_document_bytes, None, &cancel, sink).map(drop)
        }))
    }

    fn open_descriptor(path: &Path) -> Result<(File, Metadata)> {
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
        let fd = rustix::fs::open(path, flags, Mode::empty()).map_err(|errno| Error::Io {
            context: format!("`{}`", path.display()),
            source: std::io::Error::from(errno),
        })?;
        let file = File::from(fd);
        let meta = file.metadata().map_err(|source| Error::Io {
            context: format!("`{}`", path.display()),
            source,
        })?;
        Ok((file, meta))
    }

    /// Streams from any `Read` source (`.tar.gz`, `.tar`, or bare `.ndjson`).
    pub fn from_reader<R: Read + Send + 'static>(reader: R, limits: ImportLimits) -> Self {
        Self::spawn(limits, move |cancel, sink| {
            let cancellable = CancelReader::new(reader, Arc::clone(&cancel));
            read_archive_with_cancel(cancellable, limits, &cancel, sink)
        })
    }

    fn spawn<F>(limits: ImportLimits, work: F) -> Self
    where
        F: FnOnce(Arc<AtomicBool>, &mut ChannelSink) -> Result<()> + Send + 'static,
    {
        let queue = Arc::new(BoundedQueue::with_bytes(
            ENTRY_CHANNEL_CAPACITY,
            limits.pipeline_bytes,
        ));
        let active_body: ActiveBodySlot = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));

        let q_clone = Arc::clone(&queue);
        let b_clone = Arc::clone(&active_body);
        let c_clone = Arc::clone(&cancel);
        let handle = thread::Builder::new()
            .name("liberty-import-reader".to_owned())
            .spawn(move || {
                let mut sink = ChannelSink::new(q_clone, b_clone, Arc::clone(&c_clone));
                let outcome = work(c_clone, &mut sink);
                sink.finish(outcome)
            });
        match handle {
            Ok(join) => Self {
                limits,
                queue,
                active_body,
                cancel,
                handle: Some(join),
            },
            Err(source) => {
                let io_err = Error::Io {
                    context: "spawning archive reader thread".to_owned(),
                    source,
                };
                if let Err(unsent) = queue.send_blocking(Err(io_err)) {
                    tracing::error!(?unsent, "failed queuing thread-spawn error");
                }
                queue.close_producer();
                Self {
                    limits,
                    queue,
                    active_body,
                    cancel,
                    handle: None,
                }
            }
        }
    }

    /// Import and its offline check require the document header before
    /// any asset or metadata. Raw inspection sees every entry as read.
    pub(crate) async fn next_for_import(&mut self) -> Option<Result<ArchiveEntry>> {
        match self.queue.recv_async().await {
            Some(Ok((Some(section), _))) => {
                Some(Err(section.out_of_order("data.ndjson".to_owned())))
            }
            next => self.unpack(next),
        }
    }

    /// Receives the next typed entry asynchronously.
    pub async fn next(&mut self) -> Option<Result<ArchiveEntry>> {
        let next = self.queue.recv_async().await;
        self.unpack(next)
    }

    /// Receives the next typed entry synchronously without a Tokio runtime.
    pub fn next_blocking(&mut self) -> Option<Result<ArchiveEntry>> {
        let next = self.queue.recv_blocking();
        self.unpack(next)
    }

    fn unpack(&mut self, next: Option<QueuedEntry>) -> Option<Result<ArchiveEntry>> {
        match next {
            Some(item) => Some(item.map(|(_, entry)| entry)),
            None => self.join_reader(),
        }
    }

    fn join_reader(&mut self) -> Option<Result<ArchiveEntry>> {
        let handle = self.handle.take()?;
        match handle.join() {
            Ok(Some(err)) => Some(Err(err)),
            Ok(None) => None,
            Err(panic_payload) => {
                tracing::error!(?panic_payload, "archive reader thread panicked");
                Some(Err(Error::ReaderPanicked))
            }
        }
    }
}

impl Drop for ArchiveReader {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.queue.cancel();
        if let Some(body) = self
            .active_body
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            body.cancel();
        }
        if let Some(handle) = self.handle.take()
            && let Err(panic_payload) = handle.join()
        {
            tracing::error!(?panic_payload, "archive reader thread panicked during drop");
        }
    }
}

/// Synchronously streams a `.tar.gz`, `.tar`, or bare `.ndjson` reader into
/// `sink` on the calling thread (`O(archive_bytes)` time, `O(line + chunk)`
/// memory). Shared by [`ArchiveReader`] and the `import_archive` fuzz target.
pub fn read_archive_sync<R: Read, S: ArchiveSink>(
    reader: R,
    limits: ImportLimits,
    sink: &mut S,
) -> Result<()> {
    let cancel = Arc::new(AtomicBool::new(false));
    read_archive_with_cancel(reader, limits, &cancel, &mut RawSink(sink))
}

fn read_archive_with_cancel<R: Read, S: SectionSink>(
    mut reader: R,
    limits: ImportLimits,
    cancel: &Arc<AtomicBool>,
    sink: &mut S,
) -> Result<()> {
    let prefix = peek_bytes(&mut reader, 2, None)?;
    if is_gzip_magic(&prefix) {
        let guard = RatioGuard::default();
        let chained = Cursor::new(prefix).chain(reader);
        let gz = GzipRatioReader::new(chained, limits.max_gzip_ratio, guard.clone());
        return read_uncompressed(gz, limits, Some(&guard), cancel, sink);
    }
    let chained = Cursor::new(prefix).chain(reader);
    read_uncompressed(chained, limits, None, cancel, sink)
}

fn read_uncompressed<R: Read, S: SectionSink>(
    mut reader: R,
    limits: ImportLimits,
    ratio: Option<&RatioGuard>,
    cancel: &Arc<AtomicBool>,
    sink: &mut S,
) -> Result<()> {
    let header = peek_bytes(&mut reader, 512, ratio)?;
    if header.is_empty() {
        return Ok(());
    }
    let chained = Cursor::new(header.clone()).chain(reader);
    if is_tar_header(&header) {
        read_tar_stream(chained, limits, ratio, cancel, sink)
    } else {
        let sink = sink.section(None);
        let flow = read_ndjson_stream(chained, limits.max_document_bytes, ratio, cancel, sink)?;
        if flow.is_continue()
            && !cancel.load(Ordering::Acquire)
            && let Some(err) = ratio.and_then(RatioGuard::take_error)
        {
            return Err(err);
        }
        Ok(())
    }
}
