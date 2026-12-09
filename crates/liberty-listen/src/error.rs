//! Why a subscription could not start or ended: typed, never a silent
//! gap. A subscriber that fell behind is cut off ([`End::Lagged`]: the
//! client reconnects and resumes); one whose dataset's log was pruned past
//! the tailer by history retention is reset ([`End::Reset`]: the client
//! reconnects and refetches, while the tailer advances past retention and
//! keeps going); a dataset whose log cannot be delivered halts
//! ([`End::Halted`]: the condition does not fix itself).

use std::sync::Arc;

use liberty_core::DocumentId;
use liberty_store::StoreError;

/// A subscription that could not start.
#[derive(Debug, thiserror::Error)]
pub enum ListenError {
    /// The resume token (`Last-Event-ID`) is not `<transaction>#<document>`.
    #[error("Invalid listener resume token: {0}")]
    ResumeToken(String),
    /// The filter reads documents other than the one that changed (a
    /// second `*` or a `->`): listeners match one document at a time.
    #[error("listener filters may only test the changed document: {0}")]
    UnsupportedFilter(&'static str),
    /// The filter did not compile or bind.
    #[error(transparent)]
    Filter(#[from] liberty_groq::Error),
    /// The dataset's tailer halted; see [`HaltReason`].
    #[error("listening to this dataset stopped: {0}")]
    Halted(HaltReason),
    /// The dataset's tailer stopped twice while the listener registered
    /// (it went idle at that moment): the client retries.
    #[error("the dataset's tailer stopped while the listener registered")]
    TailerStopped,
    /// Reading the log failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// How a live subscription ended, after every whole transaction it had
/// queued was delivered.
#[derive(Debug, Clone, thiserror::Error)]
pub enum End {
    /// It fell behind and was cut off: end the stream without a
    /// `disconnect` event, so the client reconnects and resumes.
    #[error("the listener fell behind ({0}) and was cut off")]
    Lagged(CutOff),
    /// History retention pruned the log after `after` through `through`:
    /// end the stream without a `disconnect` event, so the client reconnects
    /// and receives `reset` (or `restart` on live events) while the tailer
    /// continues from past the retention watermark.
    #[error("history retention pruned the log after seq {after} through seq {through}")]
    Reset {
        /// The last position read before the pruned stretch.
        after: u64,
        /// The retention watermark: the last pruned position.
        through: u64,
    },
    /// The dataset's tailer halted. Close the stream so the client can
    /// reconnect and resume once delivery is restored.
    #[error("listening to this dataset stopped: {0}")]
    Halted(HaltReason),
    /// The listener's filter failed on a changed document (a budget, a
    /// `->`): end the stream with a `channelError`.
    #[error("the listener filter failed: {0}")]
    Filter(#[source] FilterFailure),
    /// Reading the log for a resume failed (transient): end the stream
    /// without a `disconnect` event, so the client resumes again.
    #[error("reading the log failed: {0}")]
    Interrupted(#[source] InterruptReason),
}

/// Why a listener's filter failed on a changed document.
#[derive(Debug, Clone, thiserror::Error)]
pub enum FilterFailure {
    /// Evaluating the GROQ filter failed (a budget, a deref).
    #[error("{0}")]
    Eval(#[source] Arc<liberty_groq::Error>),
    /// The document's bodies were needed and not materialized: a bug.
    #[error("document {0} was tested before its bodies were read")]
    MissingBodies(DocumentId),
}

impl From<liberty_groq::Error> for FilterFailure {
    fn from(error: liberty_groq::Error) -> Self {
        Self::Eval(Arc::new(error))
    }
}

/// Why a live subscription was interrupted without halting the dataset
/// (transient; the client reconnects and resumes).
#[derive(Debug, Clone, thiserror::Error)]
pub enum InterruptReason {
    /// Reading the log or document bodies during a resume failed transiently.
    #[error("{0}")]
    Store(#[source] Arc<StoreError>),
    /// The log ended before the transaction the tailer had already delivered.
    #[error("the log ends before seq {through}")]
    LogTruncated {
        /// The sequence number the tailer delivered.
        through: u64,
    },
    /// The dataset's tailer stopped without publishing a terminal reason.
    #[error("the dataset's tailer stopped")]
    TailerStopped,
}

impl From<StoreError> for InterruptReason {
    fn from(error: StoreError) -> Self {
        Self::Store(Arc::new(error))
    }
}

/// Which bound a cut-off subscriber reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CutOff {
    /// Its queue holds `ListenLimits::listener_queue_transactions`.
    #[error("queue full")]
    QueueFull,
    /// Its queued transactions hold `ListenLimits::listener_queue_bytes`.
    #[error("queued bytes")]
    Bytes,
    /// All subscribers' queued transactions hold
    /// `ListenLimits::listen_buffer_total_bytes`.
    #[error("node queued bytes")]
    NodeBytes,
}

/// Why a dataset's tailer stopped delivering: a bug or a corrupt log,
/// never a transient failure (those are retried). The store's one
/// classification of a log that cannot be followed
/// (`liberty_store::Corruption`), shared with the webhook worker.
pub use liberty_store::Corruption as HaltReason;

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use liberty_store::StoreError;

    use super::{End, FilterFailure, InterruptReason};

    #[test]
    fn filter_and_interrupted_preserve_source_chains_and_messages() {
        let groq_err = liberty_groq::parse("[").unwrap_err();
        let expected_groq = groq_err.to_string();
        let filter_end = End::Filter(FilterFailure::from(groq_err));
        assert_eq!(
            filter_end.to_string(),
            format!("the listener filter failed: {expected_groq}")
        );
        let failure = filter_end.source().expect("FilterFailure source");
        assert!(failure.source().is_some(), "groq Error source");

        let interrupted_store =
            End::Interrupted(InterruptReason::from(StoreError::ProjectNotFound));
        assert_eq!(
            interrupted_store.to_string(),
            format!("reading the log failed: {}", StoreError::ProjectNotFound)
        );
        let reason = interrupted_store.source().expect("InterruptReason source");
        assert!(reason.source().is_some(), "StoreError source");

        let truncated = End::Interrupted(InterruptReason::LogTruncated { through: 42 });
        assert_eq!(
            truncated.to_string(),
            "reading the log failed: the log ends before seq 42"
        );
        let stopped = End::Interrupted(InterruptReason::TailerStopped);
        assert_eq!(
            stopped.to_string(),
            "reading the log failed: the dataset's tailer stopped"
        );
    }
}
