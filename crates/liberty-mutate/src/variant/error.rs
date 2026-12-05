//! Typed errors of the content variant planner (`liberty-mutate/src/variant/`).

use liberty_core::{DocumentId, DocumentIdError, VariantIdError};

use crate::{Error, InvalidDocument, RevisionMismatch};

/// Why planning a [`crate::VariantAction`] failed. `E` is the source's error
/// ([`crate::TxnSource::Error`]), preserved without lossy formatting.
#[derive(Debug, thiserror::Error)]
pub enum VariantPlanError<E> {
    /// A variant domain, validation, or precondition rule failed.
    #[error(transparent)]
    Variant(#[from] VariantError),
    /// Reading a document from the caller's [`crate::TxnSource`] failed.
    #[error("reading variant documents failed")]
    Source(#[source] E),
}

/// Domain and validation failures of [`crate::VariantAction`] planning.
#[derive(Debug, thiserror::Error)]
pub enum VariantError {
    /// The target variant definition `_.variants.<id>` or document was not found.
    #[error("variant {id} was not found")]
    NotFound {
        /// The missing document id.
        id: DocumentId,
    },
    /// A variant definition or variant document with that identity already exists.
    #[error("variant {id} already exists")]
    AlreadyExists {
        /// The existing document id.
        id: DocumentId,
    },
    /// An optimistic revision guard did not match the stored `_rev`.
    #[error("variant {id} revision mismatch")]
    RevisionMismatch {
        /// The document whose revision did not match.
        id: DocumentId,
        /// Its revision and the one the action named.
        mismatch: RevisionMismatch,
    },
    /// A condition key violated `[a-z][a-z0-9_-]{0,63}` or used a reserved prefix.
    #[error("invalid variant condition key {key:?}")]
    InvalidConditionKey {
        /// The rejected key.
        key: String,
    },
    /// A condition value was empty.
    #[error("variant condition value for {key:?} must not be empty")]
    EmptyConditionValue {
        /// The condition key whose value was empty.
        key: String,
    },
    /// A `variant.definition.edit` or `document.variant.edit` patch targeted an
    /// immutable or forbidden path.
    #[error("variant edit path is immutable: {path}")]
    InvalidPatchPath {
        /// The offending path.
        path: String,
    },
    /// A variant definition field has an invalid type or value after creation or edit.
    #[error("invalid variant definition field {field:?}: {reason}")]
    InvalidDefinitionField {
        /// The offending field name.
        field: &'static str,
        /// Why the field value was rejected.
        reason: &'static str,
    },
    /// The action named an invalid `bundleId` (e.g. `"published"` on publish,
    /// `"drafts"` on unpublish).
    #[error("invalid variant bundle id {bundle_id:?}")]
    InvalidBundle {
        /// The offending bundle id.
        bundle_id: String,
    },
    /// `published_id` was a draft or version id rather than a base published id.
    #[error("variant publishedId must be a published document id, got {id}")]
    InvalidPublishedId {
        /// The rejected document id.
        id: DocumentId,
    },
    /// The variant id failed validation.
    #[error(transparent)]
    InvalidId(#[from] VariantIdError),
    /// A derived or referenced document id failed [`DocumentId`] validation.
    #[error("invalid variant document id: {0}")]
    InvalidDocumentId(#[from] DocumentIdError),
    /// A supplied or derived document body failed document shape checks.
    #[error("invalid variant document body: {0}")]
    InvalidDocument(#[from] InvalidDocument),
    /// Applying a patch to validate a variant definition failed.
    #[error(transparent)]
    Patch(#[from] Error),
}
