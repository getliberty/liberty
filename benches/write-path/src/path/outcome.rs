//! Typed results of a write, and the PostgreSQL error codes the candidate
//! functions raise (store migration `0008_write_path.sql`, `sql/fallback_functions.sql`).

/// What a write request ended as (the response a client would get).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommitOutcome {
    /// Committed; `seq` is known at commit under A, later under D*.
    Committed {
        /// The seq (A only).
        seq: Option<i64>,
    },
    /// 409 `transactionAlreadyExistsError` (Studio: success).
    AlreadyExists,
    /// 409 `documentRevisionIDDoesNotMatchError` (Studio: terminal).
    RevisionMismatch,
    /// 409 `transactionConflictError` (Studio retries with the same id).
    Conflict,
    /// 429/503: refused by admission or no writer owns the dataset.
    Shed,
}

impl CommitOutcome {
    /// The row label in reports.
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Committed { .. } => "committed",
            Self::AlreadyExists => "409 transactionAlreadyExists",
            Self::RevisionMismatch => "409 documentRevisionIDDoesNotMatch",
            Self::Conflict => "409 transactionConflict",
            Self::Shed => "503 shed",
        }
    }
}

/// A PostgreSQL error the write paths map (C2, WPD §6 step 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DbCode {
    /// OL001: `rev = expected` matched no row.
    RevisionPrecondition,
    /// OL002: a created document exists.
    DocumentExists,
    /// OL003 or a `txn_index` unique violation: the transaction id exists.
    TransactionExists,
    /// OL010: the single writer's epoch is stale.
    Fenced,
    /// OL900: the sequencer's chain assertion.
    ChainViolation,
    /// Deadlock, serialization failure or lock timeout.
    Contention,
}

impl DbCode {
    /// The code of `error`, when it is one the write paths map.
    pub(crate) fn of(error: &sqlx::Error) -> Option<Self> {
        let code = error.as_database_error()?.code()?;
        Some(match code.as_ref() {
            "OL001" => Self::RevisionPrecondition,
            "OL002" => Self::DocumentExists,
            "OL003" | "23505" => Self::TransactionExists,
            "OL010" => Self::Fenced,
            "OL900" => Self::ChainViolation,
            "40P01" | "40001" | "55P03" => Self::Contention,
            _ => return None,
        })
    }
}
