//! What a failed `liberty_write.commit_txn` call means for the commit
//! loop: classified by SQLSTATE, never by message text.
//! Only errors of the commit statement itself are classified here; a
//! failure to get a connection is a plain [`StoreError`](crate::StoreError).

use crate::sqlstate::{Condition, LOCK_NOT_AVAILABLE};

/// What the commit loop does after `commit_txn` failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommitFailure {
    /// `OL003`: the transaction id is taken (C2). No retry.
    TransactionExists,
    /// The plan went stale under a concurrent writer: read and plan again,
    /// within `WriteLimits::commit_retries`.
    Replan(ReplanCause),
    /// `55P03` (`lock_timeout`) or `57014` (`statement_timeout`): look the
    /// transaction id up once; found answers `TransactionExists`, absent
    /// `Conflict`.
    TimedOut,
    /// The connection failed after the call was sent, so the commit may
    /// have happened or may still happen: settle it (`outcome`): stop the
    /// backend, then look the id up.
    Ambiguous,
    /// `OL004`: the dataset is gone or tombstoned.
    DatasetGone,
    /// `OL005`: the dataset is an active read-only mirror replica.
    MirrorReplica,
    /// `22023`: `commit_txn` refused the call itself (NULL or unequal
    /// arrays, ids out of order, a write outside an action's locked
    /// families): a writer bug, `StoreError::Invariant`.
    Malformed,
    /// Anything else (`OL900`, `OL901`, a bug, a schema problem): a typed
    /// store error, 500.
    Fault,
}

/// Why a plan went stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReplanCause {
    /// `OL001` (a revision or family changed) or `OL002` (a created id
    /// exists).
    Precondition,
    /// `40001`.
    Serialization,
    /// `40P01`: unexpected, so the caller also logs it at `error` (see `crate::locks`).
    Deadlock,
}

impl CommitFailure {
    /// What `error`, returned by the `commit_txn` statement, means.
    pub(crate) fn of(error: &sqlx::Error) -> Self {
        let code = error
            .as_database_error()
            .and_then(sqlx::error::DatabaseError::code);
        match code.as_deref() {
            Some(code) => Self::of_code(code).unwrap_or_else(|| Self::of_condition(error)),
            None => Self::of_condition(error),
        }
    }

    fn of_code(code: &str) -> Option<Self> {
        Some(match code {
            "OL003" => Self::TransactionExists,
            "OL001" | "OL002" => Self::Replan(ReplanCause::Precondition),
            "40001" => Self::Replan(ReplanCause::Serialization),
            "40P01" => Self::Replan(ReplanCause::Deadlock),
            LOCK_NOT_AVAILABLE | "57014" => Self::TimedOut,
            "OL004" => Self::DatasetGone,
            "OL005" => Self::MirrorReplica,
            "22023" => Self::Malformed,
            _ => return None,
        })
    }

    fn of_condition(error: &sqlx::Error) -> Self {
        match Condition::of(error) {
            Condition::Unavailable => Self::Ambiguous,
            Condition::Overloaded | Condition::TimedOut | Condition::Failed => Self::Fault,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CommitFailure, ReplanCause};

    #[test]
    fn stale_plans_go_back_to_the_read() {
        for (code, cause) in [
            ("OL001", ReplanCause::Precondition),
            ("OL002", ReplanCause::Precondition),
            ("40001", ReplanCause::Serialization),
            ("40P01", ReplanCause::Deadlock),
        ] {
            assert_eq!(
                CommitFailure::of_code(code),
                Some(CommitFailure::Replan(cause)),
                "{code}"
            );
        }
    }

    #[test]
    fn taken_ids_timeouts_and_gone_datasets_are_not_retried() {
        for (code, failure) in [
            ("OL003", CommitFailure::TransactionExists),
            ("55P03", CommitFailure::TimedOut),
            ("57014", CommitFailure::TimedOut),
            ("OL004", CommitFailure::DatasetGone),
            ("OL005", CommitFailure::MirrorReplica),
            ("22023", CommitFailure::Malformed),
        ] {
            assert_eq!(CommitFailure::of_code(code), Some(failure), "{code}");
        }
    }

    #[test]
    fn other_codes_fall_to_the_connection_condition() {
        for code in ["OL900", "OL901", "23505", "08006", "XX000"] {
            assert_eq!(CommitFailure::of_code(code), None, "{code}");
        }
        let io = sqlx::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
        assert_eq!(CommitFailure::of(&io), CommitFailure::Ambiguous);
        assert_eq!(
            CommitFailure::of(&sqlx::Error::PoolTimedOut),
            CommitFailure::Fault
        );
        assert_eq!(
            CommitFailure::of(&sqlx::Error::RowNotFound),
            CommitFailure::Fault
        );
    }
}
