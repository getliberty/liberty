//! Why a transaction cannot be planned. Any error fails the whole
//! transaction: it is atomic.

use liberty_core::{DocumentId, Rev};

use crate::error::Error;
use crate::transaction::document::InvalidDocument;

/// Why planning a transaction failed. `E` is the source's error
/// ([`crate::TxnSource::Error`]), kept as it is.
#[derive(Debug, thiserror::Error)]
pub enum TxnError<E> {
    /// A mutation cannot be applied (boxed: the error path is cold).
    #[error(transparent)]
    Mutation(Box<MutationError>),
    /// Reading a document or resolving a query for mutation `index`
    /// failed.
    #[error("mutation {index}: reading the transaction's documents failed")]
    Source {
        /// The position of the mutation in the request (0-based).
        index: usize,
        /// What the source reported.
        #[source]
        error: E,
    },
}

/// Mutation `index` (0-based, in request order) cannot be applied.
#[derive(Debug, thiserror::Error)]
#[error("mutation {index}: {kind}")]
pub struct MutationError {
    /// The position of the failing mutation in the request.
    pub index: usize,
    /// The document it failed on, where there is one.
    pub id: Option<DocumentId>,
    /// What went wrong.
    pub kind: MutationErrorKind,
}

/// What went wrong with one mutation. The API maps each kind to its
/// status and `error.type`.
#[derive(Debug, thiserror::Error)]
pub enum MutationErrorKind {
    /// `create` of an id that exists (`documentAlreadyExistsError`).
    #[error("document already exists")]
    AlreadyExists,
    /// `patch` of an id that does not exist.
    #[error("document not found")]
    NotFound,
    /// `ifRevisionID` does not name the document's current revision
    /// (`documentRevisionIDDoesNotMatchError`).
    #[error(transparent)]
    RevisionMismatch(#[from] RevisionMismatch),
    /// The patch cannot be applied to the document.
    #[error(transparent)]
    Patch(#[from] Error),
    /// The document the mutation would write is not valid.
    #[error(transparent)]
    InvalidDocument(#[from] InvalidDocument),
}

/// A document is not at the revision a request named: both revisions, as
/// the `documentRevisionIDDoesNotMatchError` body names them
/// (`currentRevisionID`, `expectedRevisionID`). Every write path's
/// revision check reports this one value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("document revision does not match: expected {expected}")]
pub struct RevisionMismatch {
    /// The document's revision; `None` when it does not exist.
    pub current: Option<Rev>,
    /// The revision the request named.
    pub expected: Rev,
}

impl RevisionMismatch {
    /// `expected` checked against a document at `current` (`None`:
    /// missing): the mismatch, if they differ.
    pub fn check(current: Option<&Rev>, expected: Option<&Rev>) -> Result<(), Self> {
        match expected {
            Some(expected) if current != Some(expected) => Err(Self {
                current: current.cloned(),
                expected: expected.clone(),
            }),
            Some(_) | None => Ok(()),
        }
    }
}
