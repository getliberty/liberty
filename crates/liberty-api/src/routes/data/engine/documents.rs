//! Where an evaluation's documents come from: [`Documents`] opens a source
//! only for a query that reads documents, and otherwise only checks that
//! the dataset exists, so an unknown dataset is the same 404 whatever the
//! query (`1`, a parse error or `*`).

use liberty_groq::{DocumentSource, Scan, ScanRequest, SourceError, Value};

use crate::admission::RequestBudget;
use crate::error::ApiError;

/// The two ways to reach a dataset; an evaluation runs exactly one of them.
pub(crate) struct Documents<O, E> {
    /// Opens the source of a query that reads documents (for the store: a
    /// snapshot on one pooled connection, held until the evaluation ends;
    /// it resolves the dataset itself).
    pub(crate) open: O,
    /// Checks that the dataset exists, for a query that reads none or
    /// fails to compile (for the store: one lookup, no transaction, the
    /// connection returned at once).
    pub(crate) exists: E,
}

/// Waits for `step` (opening a source, or the dataset check) until the
/// request deadline (then the timeout).
pub(super) async fn until_deadline<T>(
    budget: &RequestBudget,
    step: impl Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    tokio::time::timeout_at(budget.deadline, step)
        .await
        .map_err(|elapsed| {
            tracing::warn!(%elapsed, "no dataset or document source before the request deadline");
            ApiError::Timeout {
                duration: budget.timeout,
                gate: None,
            }
        })?
}

/// The source of a query that reads no documents
/// (`Query::reads_documents`): none was opened, so a read is a broken
/// invariant (500), never an empty result.
pub(super) struct Unopened;

impl DocumentSource for Unopened {
    fn scan(&self, _request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
        Err(Self::read())
    }

    fn get(&self, _ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
        Err(Self::read())
    }
}

impl Unopened {
    fn read() -> SourceError {
        SourceError::new("a query compiled as reading no documents read one")
    }
}
