//! Untrusted-archive security primitives: gzip expansion ratio cap, entry size
//! cap, and cancellation-aware reader wrapper. Every cap comes from
//! [`liberty_core::ImportLimits`].

use std::cell::Cell;
use std::io::{self, BufReader, Read};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::bufread::MultiGzDecoder;

use crate::Error;

/// Minimum decompressed output before enforcing `max_gzip_ratio`, so tiny valid
/// `.tar.gz` archives (whose 512-byte zero-padded tar headers compress sharply)
/// are not falsely rejected while real gzip bombs trip immediately.
const GZIP_RATIO_GRACE_BYTES: u64 = 16 * 1024;

/// Compressed read buffer for [`GzipRatioReader`], bounding compressed lookahead
/// so a multi-gigabyte gzip bomb trips within `8 KiB * max_gzip_ratio`.
const GZIP_COMPRESSED_BUF_BYTES: usize = 8 * 1024;

/// Maximum decompressed bytes emitted per `GzipRatioReader::read` call so a
/// caller passing a large buffer cannot inflate far past the ratio cap in one step.
const GZIP_DECODE_STEP_BYTES: usize = 64 * 1024;

/// Recorded gzip-ratio violation shared between [`GzipRatioReader`] and the
/// archive loop so typed [`Error::GzipRatioExceeded`] survives `tar`/`serde_json`
/// `io::Error` boundaries.
#[derive(Debug, Clone, Copy)]
pub(super) struct RatioFault {
    pub(super) compressed: u64,
    pub(super) decompressed: u64,
    pub(super) max_ratio: u32,
}

/// Shared slot holding a tripped gzip-ratio violation on the reader thread.
#[derive(Debug, Clone, Default)]
pub(super) struct RatioGuard {
    fault: Rc<Cell<Option<RatioFault>>>,
}

impl RatioGuard {
    pub(super) fn take_error(&self) -> Option<Error> {
        self.fault.get().map(|f| Error::GzipRatioExceeded {
            compressed: f.compressed,
            decompressed: f.decompressed,
            max_ratio: f.max_ratio,
        })
    }

    fn record(&self, fault: RatioFault) {
        if self.fault.get().is_none() {
            self.fault.set(Some(fault));
        }
    }
}

/// Wraps any `Read` so setting `cancel` aborts in-flight tar skips, gzip
/// inflation, or file reads promptly on the next `read()` call. `O(1)` overhead.
pub(super) struct CancelReader<R> {
    inner: R,
    cancel: Arc<AtomicBool>,
}

impl<R> CancelReader<R> {
    pub(super) const fn new(inner: R, cancel: Arc<AtomicBool>) -> Self {
        Self { inner, cancel }
    }
}

impl<R: Read> Read for CancelReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Acquire) {
            // Never `Interrupted`: `std` answers that one by reading again.
            return Err(io::Error::other("archive reader cancelled"));
        }
        self.inner.read(buf)
    }
}

/// Counts compressed bytes read from `inner` on the single blocking reader thread.
struct CountingReader<R> {
    inner: R,
    bytes: Rc<Cell<u64>>,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        let total = self.bytes.get().saturating_add(n as u64);
        self.bytes.set(total);
        Ok(n)
    }
}

/// Gzip decoder that tracks compressed vs decompressed bytes on every `read`
/// and immediately refuses streams exceeding `max_ratio`. `O(1)` extra space.
pub(super) struct GzipRatioReader<R> {
    decoder: MultiGzDecoder<BufReader<CountingReader<R>>>,
    compressed: Rc<Cell<u64>>,
    decompressed: u64,
    max_ratio: u32,
    guard: RatioGuard,
}

impl<R: Read> GzipRatioReader<R> {
    pub(super) fn new(inner: R, max_ratio: u32, guard: RatioGuard) -> Self {
        let compressed = Rc::new(Cell::new(0));
        let counted = CountingReader {
            inner,
            bytes: Rc::clone(&compressed),
        };
        let buffered = BufReader::with_capacity(GZIP_COMPRESSED_BUF_BYTES, counted);
        Self {
            decoder: MultiGzDecoder::new(buffered),
            compressed,
            decompressed: 0,
            max_ratio,
            guard,
        }
    }
}

impl<R: Read> Read for GzipRatioReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.guard.fault.get().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "gzip expansion ratio exceeded",
            ));
        }
        let step = buf.len().min(GZIP_DECODE_STEP_BYTES);
        let n = self.decoder.read(&mut buf[..step])?;
        self.decompressed = self.decompressed.saturating_add(n as u64);
        let compressed = self.compressed.get().max(1);
        let allowed = u128::from(compressed).saturating_mul(u128::from(self.max_ratio));
        if self.decompressed > GZIP_RATIO_GRACE_BYTES && u128::from(self.decompressed) > allowed {
            self.guard.record(RatioFault {
                compressed,
                decompressed: self.decompressed,
                max_ratio: self.max_ratio,
            });
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "gzip expansion ratio exceeded",
            ));
        }
        Ok(n)
    }
}

/// Recorded entry-size violation for [`BoundedEntryReader`].
#[derive(Debug, Clone)]
pub(super) struct SizeGuard {
    name: String,
    limit: u64,
    exceeded: Rc<Cell<Option<u64>>>,
}

impl SizeGuard {
    pub(super) fn new(name: String, limit: u64) -> Self {
        Self {
            name,
            limit,
            exceeded: Rc::new(Cell::new(None)),
        }
    }

    pub(super) fn take_error(&self) -> Option<Error> {
        self.exceeded.get().map(|size| Error::EntryTooLarge {
            name: self.name.clone(),
            size,
            limit: self.limit,
        })
    }
}

/// Entry reader that stops immediately if an entry yields more than `limit`
/// bytes (defense in depth alongside header size checks). `O(1)` space.
pub(super) struct BoundedEntryReader<R> {
    inner: R,
    read_bytes: u64,
    limit: u64,
    exceeded: Rc<Cell<Option<u64>>>,
}

impl<R: Read> BoundedEntryReader<R> {
    pub(super) fn new(inner: R, guard: &SizeGuard) -> Self {
        Self {
            inner,
            read_bytes: 0,
            limit: guard.limit,
            exceeded: Rc::clone(&guard.exceeded),
        }
    }

    /// An asset must deliver exactly its declared bytes. In particular,
    /// rehash mode may change an ID but must never accept a partial file.
    /// Reuse the entry cap's counter and reject growth before forwarding
    /// a chunk that exceeds the image buffer reservation.
    pub(super) fn read_asset_chunk(&mut self, buf: &mut [u8], declared: u64) -> io::Result<usize> {
        let n = self.read(buf)?;
        let kind = if self.read_bytes > declared {
            io::ErrorKind::InvalidData
        } else if n == 0 && self.read_bytes < declared {
            io::ErrorKind::UnexpectedEof
        } else {
            return Ok(n);
        };
        Err(io::Error::new(
            kind,
            format!(
                "expected {declared} bytes, read {}. Restore the complete file before retrying",
                self.read_bytes
            ),
        ))
    }
}

impl<R: Read> Read for BoundedEntryReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.exceeded.get().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "archive entry exceeded size limit",
            ));
        }
        let remaining = self.limit.saturating_sub(self.read_bytes);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "min with buf.len() guarantees the value fits in usize"
        )]
        let slice_len = remaining.saturating_add(1).min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..slice_len])?;
        self.read_bytes = self.read_bytes.saturating_add(n as u64);
        if self.read_bytes > self.limit {
            self.exceeded.set(Some(self.read_bytes));
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "archive entry exceeded size limit",
            ));
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Read as _};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::CancelReader;

    /// The reader thread is joined on drop: cancelling must end whole-stream
    /// reads, which `std` retries for as long as they answer `Interrupted`.
    #[test]
    fn cancelling_ends_a_read_of_the_whole_stream() {
        let (done, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let cancelled = Arc::new(AtomicBool::new(true));
            let mut reader = CancelReader::new(io::repeat(b' '), cancelled);
            done.send(reader.read_to_end(&mut Vec::new()).is_err())
        });
        assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Ok(true));
    }
}
