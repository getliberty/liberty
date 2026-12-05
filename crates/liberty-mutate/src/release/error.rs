//! Typed errors of the content release state machine (`liberty-mutate/src/release/`).

use liberty_core::{DocumentId, ReleaseId, ReleaseIdError, ReleaseState};

use crate::{InvalidDocument, ReleaseActionKind, RevisionMismatch};

/// Why a [`crate::ReleaseAction`] could not be planned.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReleaseError {
    /// The target release document `_.releases.<id>` does not exist.
    #[error("release {release} not found")]
    NotFound {
        /// The release.
        release: ReleaseId,
    },
    /// A release document with that id already exists.
    #[error("release {release} already exists")]
    AlreadyExists {
        /// The release.
        release: ReleaseId,
    },
    /// `ifRevisionID` did not match the release document's current `_rev`.
    #[error("release document {id}: {mismatch}")]
    RevisionMismatch {
        /// The release document (`_.releases.<id>`), as the planner names it.
        id: DocumentId,
        /// Its document's revision and the one the action named.
        mismatch: RevisionMismatch,
    },
    /// The release's current state does not allow this action.
    #[error("release {release}: not permitted to apply {action:?} in state {from}")]
    InvalidTransition {
        /// The release.
        release: ReleaseId,
        /// The release's current state.
        from: ReleaseState,
        /// The rejected action kind.
        action: ReleaseActionKind,
    },
    /// A `release.edit` patch targeted a path outside `metadata`.
    #[error("release edit patch path must start with `metadata`: {path}")]
    InvalidMetadataPath {
        /// The offending path.
        path: String,
    },
    /// Creating or populating the release would exceed a configured limit.
    #[error("release limit exceeded (limit {limit})")]
    LimitExceeded {
        /// The configured cap.
        limit: u32,
    },
    /// The release id failed validation.
    #[error(transparent)]
    InvalidId(#[from] ReleaseIdError),
    /// A release, version, or imported document body failed document validation.
    #[error("invalid release document: {0}")]
    InvalidDocument(#[from] InvalidDocument),
    /// A release or version document violated a structural release invariant
    /// (such as a missing/unknown `state`, non-object `metadata`, or mismatched id).
    #[error("invalid release data: {message}")]
    InvalidData {
        /// What invariant was violated.
        message: String,
    },
}
