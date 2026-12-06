//! Public request and response types for [`crate::Store::incoming_references`].

use std::num::NonZeroUsize;

use liberty_core::{DatasetName, DocumentId, ProjectId};

/// Request for incoming references pointing to `(target_dataset, target_id)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingReferencesRequest {
    /// Dataset containing the referenced target document.
    pub target_dataset: DatasetName,
    /// Document id of the referenced target document.
    pub target_id: DocumentId,
    /// When `true`, skip extracting reference field `paths`.
    pub exclude_paths: bool,
    /// Maximum number of items returned in `references`.
    pub limit: NonZeroUsize,
}

/// One readable document referencing the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingReference {
    /// Project owning the referring document.
    pub project_id: ProjectId,
    /// Dataset containing the referring document.
    pub dataset_name: DatasetName,
    /// Document id of the referring document.
    pub document_id: DocumentId,
    /// Field paths pointing at the target, when `exclude_paths` is `false`.
    pub paths: Option<Vec<String>>,
}

/// Outcome of [`crate::Store::incoming_references`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingReferencesResult {
    /// Total readable referring documents found across all scanned datasets.
    pub total_count: usize,
    /// Up to `request.limit` readable referring documents.
    pub references: Vec<IncomingReference>,
}
