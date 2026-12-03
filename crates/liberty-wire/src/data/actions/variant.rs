//! Content variant action bodies (see
//! `vendor/sanity/packages/sanity/src/core/variants/ACTIONS.md`; v ≥
//! 2025-08-18): variant definition CRUD and document variant lifecycle
//! actions. Unknown fields are refused (400).

use std::collections::BTreeMap;

use liberty_core::{DocumentId, Rev, VariantId};
use serde::{Deserialize, Serialize};

/// `sanity.action.variant.definition.create`: create `_.variants.<variantId>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VariantDefinitionCreateAction<D> {
    /// Short variant id (one path segment).
    pub variant_id: VariantId,
    /// Exact-match condition map; empty or omitted creates an inert definition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conditions: Option<BTreeMap<String, String>>,
    /// Numeric priority (defaults to `0` when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
    /// Free-form UI metadata (`title`, `description`, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<D>,
}

/// `sanity.action.variant.definition.edit`: patch mutable fields
/// (`conditions`, `priority`, `metadata`) of `_.variants.<variantId>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VariantDefinitionEditAction<P> {
    /// Short variant id.
    pub variant_id: VariantId,
    /// Patch operations without an `_id`.
    pub patch: P,
    /// Optimistic concurrency guard on the definition's `_rev`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_revision_id: Option<Rev>,
}

/// `sanity.action.variant.definition.delete`: delete `_.variants.<variantId>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VariantDefinitionDeleteAction {
    /// Short variant id.
    pub variant_id: VariantId,
    /// Optimistic concurrency guard on the definition's `_rev`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_revision_id: Option<Rev>,
}

/// `sanity.action.document.variant.create`: create a variant-scoped version
/// document (`versions.<scopeId>.<publishedId>`) from either a document body
/// or a copy of `baseId`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentVariantCreateAction<D> {
    /// The base published document id of the group.
    pub published_id: DocumentId,
    /// The variant definition id.
    pub variant_id: VariantId,
    /// Target bundle (`"drafts"` or a release name; omitted = variant of published).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    /// Form A: initial document body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<D>,
    /// Form B: document id to copy from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_id: Option<DocumentId>,
    /// Form B: optimistic concurrency guard on `base_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_base_revision_id: Option<Rev>,
}

/// `sanity.action.document.variant.edit`: patch a variant-scoped document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentVariantEditAction<P> {
    /// The base published document id of the group.
    pub published_id: DocumentId,
    /// The variant definition id.
    pub variant_id: VariantId,
    /// Target bundle (`"drafts"` or a release name; omitted = variant of published).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    /// Patch operations without an `_id`.
    pub patch: P,
}

/// `sanity.action.document.variant.publish`: publish a draft- or
/// release-scoped variant into the variant-of-published document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentVariantPublishAction {
    /// The base published document id of the group.
    pub published_id: DocumentId,
    /// The variant definition id.
    pub variant_id: VariantId,
    /// Source bundle (`"drafts"` or a release name; `"published"` rejected).
    pub bundle_id: String,
    /// Optimistic concurrency guard on the source variant document's `_rev`
    /// (`ifVersionRevisionId` as sent by `@sanity/client`; hosted Content Lake
    /// rejects `ifSourceRevisionId` with `400 json: unknown field`, WP §5.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_version_revision_id: Option<Rev>,
    /// Optimistic concurrency guard on the variant-of-published target's `_rev`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_published_variant_revision_id: Option<Rev>,
}

/// `sanity.action.document.variant.unpublish`: hard-unpublish the
/// variant-of-published document (when `bundle_id` is omitted) or
/// soft-unpublish a release-scoped variant (`bundle_id` = release name).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentVariantUnpublishAction {
    /// The base published document id of the group.
    pub published_id: DocumentId,
    /// The variant definition id.
    pub variant_id: VariantId,
    /// Omitted for variant-of-published; release name for soft unpublish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
}

/// `sanity.action.document.variant.delete`: delete a variant-scoped version
/// document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentVariantDeleteAction {
    /// The base published document id of the group.
    pub published_id: DocumentId,
    /// The variant definition id.
    pub variant_id: VariantId,
    /// Bundle whose variant document is deleted (`"drafts"`, release name, or omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    /// Also remove history from the transaction log (defaults to `false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge: Option<bool>,
}
