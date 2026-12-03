//! [`ListenLimits`]: the listener stream and the tailer that feeds it.

use std::time::Duration;

/// Budgets of `/data/listen`. The `:` keep-alive comment interval is
/// `HttpLimits.keep_alive`, its one home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ListenLimits {
    /// How often a tailer reads the log when no `NOTIFY` woke it: a safety
    /// poll, never the delivery path.
    pub tailer_poll: Duration,
    /// Sequenced transactions one tailer read returns at most; a full page
    /// is followed by the next at once.
    pub tail_page: u32,
    /// Matched transactions queued for one subscriber; a subscriber that
    /// falls further behind is cut off (the client reconnects and
    /// resumes), never buffered without bound.
    pub listener_queue_transactions: usize,
    /// Event bytes queued for one subscriber; past it, cut off as above.
    /// (`u32`: one budget is one semaphore acquisition.)
    pub listener_queue_bytes: u32,
    /// Event bytes queued for all subscribers of the node together.
    pub listen_buffer_total_bytes: u32,
    /// Document bodies the node's tailers keep, all datasets together, to
    /// roll forward with each transaction's effects (a miss reads the
    /// store).
    pub document_cache_bytes: u32,
    /// How long a dataset's tailer lives on without subscribers, so a
    /// reconnect storm does not restart it.
    pub idle_tailer: Duration,
    /// How long a dataset whose tailer halted (a log it cannot deliver)
    /// refuses new listeners before a fresh tailer tries again.
    pub halt_retry: Duration,
    /// How far behind the head a resume token may be; older answers
    /// `reset` (M2 plan Q7).
    pub resume_max_events: usize,
}

impl ListenLimits {
    /// The defaults (`Limits::DEFAULT.listen`).
    pub const DEFAULT: Self = Self {
        tailer_poll: Duration::from_secs(1),
        tail_page: 1_000,
        listener_queue_transactions: 1_024,
        listener_queue_bytes: 8 << 20,
        listen_buffer_total_bytes: 256 << 20,
        document_cache_bytes: 64 << 20,
        idle_tailer: Duration::from_secs(30),
        halt_retry: Duration::from_secs(30),
        resume_max_events: 10_000,
    };
}
