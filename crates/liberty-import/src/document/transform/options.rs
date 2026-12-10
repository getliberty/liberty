//! The typed options and summary of [`super::transform_document`].

use std::collections::HashMap;

use liberty_core::{AssetId, ProjectId};

/// Options controlling document pointer restoration and reference clean-up.
#[derive(Debug, Clone, Copy, Default)]
pub struct TransformOptions<'a> {
    /// Target project id written into `_projectId` on cross-dataset references.
    pub target_project_id: Option<&'a ProjectId>,
    /// When `true`, references carrying `_dataset` (outside `_system`) are
    /// dropped (matching `--skip-cross-dataset-references`).
    pub skip_cross_dataset_references: bool,
    /// Literal CDN hostnames to detect and count in string fields without
    /// rewriting them (Q7). Callers pass `liberty_wire::SANITY_CDN_SUFFIXES`.
    pub literal_cdn_hosts: &'a [&'a str],
    /// Assets imported under the id of their bytes (`--rehash-mismatched-assets`,
    /// Q5): restored pointers and plain local references use the new ids.
    pub rehashed_assets: Option<&'a HashMap<AssetId, AssetId>>,
}

/// Typed summary returned by [`transform_document`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransformReport {
    /// The asset ids the references restored from `_sanityAsset` pointers
    /// name (a rehashed asset's new id), in encounter order.
    pub restored_assets: Vec<AssetId>,
    /// Number of reference objects normalized (`_type` added, `_projectId` or `_ref` changed).
    pub cleaned_references: usize,
    /// Number of cross-dataset references dropped under `skip_cross_dataset_references`.
    pub dropped_cross_dataset_references: usize,
    /// Number of literal CDN URL occurrences found in string fields (Q7, untouched).
    pub literal_cdn_urls: usize,
    /// `_dataset` of each kept cross-dataset reference, in encounter order.
    pub cross_datasets: Vec<String>,
}

impl TransformReport {
    /// Whether the transform edited the document (a reference restored,
    /// cleaned or dropped); when not, the writer stores the raw text. A
    /// rule that edits a document counts its edit here: the one home of
    /// "changed".
    pub fn changed(&self) -> bool {
        !self.restored_assets.is_empty()
            || self.cleaned_references > 0
            || self.dropped_cross_dataset_references > 0
    }

    /// Whether this document contained at least one literal CDN URL (Q7).
    pub const fn has_literal_cdn_urls(&self) -> bool {
        self.literal_cdn_urls > 0
    }
}
