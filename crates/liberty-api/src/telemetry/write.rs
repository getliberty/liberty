//! Write path telemetry (plan 2026-12-04-observability §2, OBS-9): every
//! document commit the API runs (`/data/mutate`, `/data/actions`, comment
//! writes, the asset document of an upload) timed around its store call by
//! [`timed_commit`] and recorded on `liberty.commit.duration` by a closed
//! [`CommitResult`]; the histogram's count with result `conflict` is the
//! write conflict rate. No tenant, document or transaction id is recorded.

use std::future::Future;
use std::time::Instant;

use liberty_assets::{AssetError, DocumentsError};
use liberty_core::telemetry::{AttributeKey, Histogram};
use liberty_store::{CommitError, ThreadCommitError};

use super::{Attribute, AttributeValue, Recorder};

/// How a commit ended, as `liberty.commit.result`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommitResult {
    /// It committed.
    Committed,
    /// Its transaction id was already used (Studio reads it as success).
    Exists,
    /// Concurrent writes kept invalidating it: the client retries.
    Conflict,
    /// The request cannot be applied (a mutation, action, selection,
    /// permission or unsupported kind): the client's to fix.
    Rejected,
    /// Sequencing halted, or the outcome is unknown: the server's state.
    Unavailable,
    /// The store failed.
    Failed,
}

impl CommitResult {
    /// The result of `result`. `O(1)`, no allocation.
    pub(crate) fn of<T, E: CommitFailure>(result: &Result<T, E>) -> Self {
        result
            .as_ref()
            .map_or_else(CommitFailure::commit_result, |_| Self::Committed)
    }

    /// The value as exported.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Committed => "committed",
            Self::Exists => "exists",
            Self::Conflict => "conflict",
            Self::Rejected => "rejected",
            Self::Unavailable => "unavailable",
            Self::Failed => "failed",
        }
    }

    const fn attribute(self) -> Attribute {
        Attribute {
            key: AttributeKey::LibertyCommitResult,
            value: AttributeValue::Static(self.as_str()),
        }
    }
}

/// An error a commit can end in, as its [`CommitResult`].
pub(crate) trait CommitFailure {
    /// How the commit ended. `O(1)`, no allocation.
    fn commit_result(&self) -> CommitResult;
}

impl CommitFailure for CommitError {
    fn commit_result(&self) -> CommitResult {
        match self {
            Self::TransactionExists => CommitResult::Exists,
            Self::Conflict => CommitResult::Conflict,
            Self::SequencingHalted | Self::OutcomeUnknown => CommitResult::Unavailable,
            Self::Store(_) => CommitResult::Failed,
            Self::Mutation(_)
            | Self::Action { .. }
            | Self::Release { .. }
            | Self::Variant { .. }
            | Self::Selection { .. }
            | Self::Invalid(_)
            | Self::PermissionDenied { .. }
            | Self::NotImplemented(_) => CommitResult::Rejected,
        }
    }
}

/// A comment thread commit: its planner refusing the write is a rejection.
impl<E> CommitFailure for ThreadCommitError<E> {
    fn commit_result(&self) -> CommitResult {
        match self {
            Self::Commit(error) => error.commit_result(),
            Self::Aborted(_) => CommitResult::Rejected,
        }
    }
}

/// An upload's commit step: creating its asset document.
impl CommitFailure for AssetError {
    fn commit_result(&self) -> CommitResult {
        match self {
            Self::Documents(DocumentsError::Commit(error)) => error.commit_result(),
            Self::Documents(DocumentsError::Forbidden | DocumentsError::Invalid(_)) => {
                CommitResult::Rejected
            }
            // The commit step fails only with `Documents`; any other error
            // there would be the server's own failure.
            Self::Documents(
                DocumentsError::Store(_)
                | DocumentsError::Stored(_)
                | DocumentsError::UnexpectedReceipt,
            )
            | Self::NotFound
            | Self::Unsupported(_)
            | Self::InvalidImage(_)
            | Self::InvalidParams(_)
            | Self::Unauthenticated
            | Self::BodyRead(_)
            | Self::TooLarge { .. }
            | Self::Busy
            | Self::Panicked { .. }
            | Self::HashCollision
            | Self::IdMismatch { .. }
            | Self::Headers(_)
            | Self::Forbidden
            | Self::Catalog(_)
            | Self::Blob(_) => CommitResult::Failed,
        }
    }
}

/// Runs `commit` (a store commit, not yet started), recording how long it
/// took and how it ended. One clock read on each side and one histogram
/// recording; never allocates.
pub(crate) async fn timed_commit<T, E: CommitFailure>(
    recorder: &dyn Recorder,
    commit: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let started = Instant::now();
    let result = commit.await;
    record_commit(recorder, started.elapsed().as_secs_f64(), &result);
    result
}

/// Records one commit of `seconds` that ended in `result`.
fn record_commit<T, E: CommitFailure>(
    recorder: &dyn Recorder,
    seconds: f64,
    result: &Result<T, E>,
) {
    recorder.record(
        Histogram::CommitDuration,
        seconds,
        &[CommitResult::of(result).attribute()],
    );
}

#[cfg(test)]
mod tests {
    use liberty_store::{CommitError, StoreError};

    use super::CommitResult;

    #[test]
    fn commit_results_are_closed_and_classify_conflicts() {
        let cases: [(Result<(), CommitError>, &str); 6] = [
            (Ok(()), "committed"),
            (Err(CommitError::TransactionExists), "exists"),
            (Err(CommitError::Conflict), "conflict"),
            (Err(CommitError::SequencingHalted), "unavailable"),
            (Err(CommitError::NotImplemented("a kind")), "rejected"),
            (
                Err(CommitError::Store(StoreError::Invariant("a bug"))),
                "failed",
            ),
        ];
        for (result, expected) in cases {
            assert_eq!(CommitResult::of(&result).as_str(), expected);
        }
    }
}
