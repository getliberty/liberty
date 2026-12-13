//! [`Stdout`]: where log lines go, without ever blocking a request. Lines
//! are queued (at most `log_lines_buffered`) and written by one thread
//! (`tracing-appender`'s non-blocking writer, lossy); a full queue drops
//! the line and counts it on `liberty.log.dropped`, so a slow journald or
//! docker pipe costs lines, not request latency. [`LogGuard`] flushes the
//! queue when the process ends.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use liberty_api::telemetry::Recorder;
use liberty_core::TelemetryLimits;
use liberty_core::telemetry::Counter;
use tracing_appender::non_blocking::{NonBlocking, NonBlockingBuilder, WorkerGuard};
use tracing_subscriber::fmt::MakeWriter;

/// Flushes queued lines when dropped: held until `main` returns.
#[derive(Debug)]
#[must_use = "dropping the guard stops the log writer"]
pub(crate) struct LogGuard {
    _flush_on_drop: WorkerGuard,
}

/// The process's stdout, non-blocking and lossy.
#[derive(Clone)]
pub(crate) struct Stdout {
    lines: NonBlocking,
    /// Where dropped lines are counted (none without metrics export).
    counts: Option<Arc<dyn Recorder>>,
    /// Dropped lines already counted.
    counted: Arc<AtomicUsize>,
}

impl Stdout {
    /// Stdout with a queue of `limits.log_lines_buffered` lines, counting
    /// dropped lines into `counts`.
    pub(crate) fn new(
        limits: TelemetryLimits,
        counts: Option<Arc<dyn Recorder>>,
    ) -> (Self, LogGuard) {
        let (lines, guard) = NonBlockingBuilder::default()
            .lossy(true)
            .buffered_lines_limit(limits.log_lines_buffered)
            .thread_name("liberty-log")
            .finish(io::stdout());
        let stdout = Self {
            lines,
            counts,
            counted: Arc::new(AtomicUsize::new(0)),
        };
        (
            stdout,
            LogGuard {
                _flush_on_drop: guard,
            },
        )
    }

    /// Counts the lines dropped since the last count. Two writers may race
    /// here; `fetch_max` gives each dropped line to exactly one of them.
    fn count_dropped(&self) {
        let Some(counts) = &self.counts else {
            return;
        };
        let dropped = self.lines.error_counter().dropped_lines();
        let before = self.counted.fetch_max(dropped, Ordering::Relaxed);
        if let Some(new) = dropped.checked_sub(before).filter(|new| *new > 0) {
            // usize is at most 64 bits on every target we build.
            counts.add(Counter::LogDropped, new as u64, &[]);
        }
    }
}

impl io::Write for Stdout {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let written = self.lines.write(line)?;
        self.count_dropped();
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.lines.flush()
    }
}

impl<'a> MakeWriter<'a> for Stdout {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl std::fmt::Debug for Stdout {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Stdout")
            .field("counted", &self.counted)
            .finish_non_exhaustive()
    }
}
