//! Typed content variant actions (`ACTIONS.md`).

use liberty_core::{DocumentId, ReleaseId, Rev, VariantId};
use liberty_value::Value;

use super::conditions::Conditions;
use super::error::VariantError;
use super::scope::{derive_scope_id, variant_document_id};
use super::targets::ResolvedDocument;
use crate::{CompiledPatch, DeleteHistory};

/// Which document bundle a variant-scoped document belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VariantBundle {
    /// Variant of the published document (`bundleId` omitted on the wire).
    Published,
    /// Drafts-scoped variant (`bundleId: "drafts"`).
    Drafts,
    /// Release-scoped variant (`bundleId: "<releaseId>"`).
    Release(ReleaseId),
}

impl VariantBundle {
    /// Computes the deterministic, server-generated opaque `scopeId` for
    /// `(variant_id, self)` (OQ-28).
    ///
    /// Cost: `O(|variant_id| + |release_id|)`.
    pub fn scope_id(&self, variant_id: &VariantId) -> Result<ReleaseId, VariantError> {
        derive_scope_id(variant_id, self)
    }

    /// Computes the full variant document id `versions.<scopeId>.<publishedId>`
    /// after verifying that `published_id` is a base published document id.
    ///
    /// Cost: `O(|variant_id| + |release_id| + |published_id|)`.
    pub fn document_id(
        &self,
        published_id: &DocumentId,
        variant_id: &VariantId,
    ) -> Result<DocumentId, VariantError> {
        variant_document_id(published_id, variant_id, self)
    }
}

/// One typed content variant action (`sanity.action.variant.definition.*` or
/// `sanity.action.document.variant.*`).
#[derive(Debug, Clone)]
pub enum VariantAction {
    /// `sanity.action.variant.definition.create`.
    DefinitionCreate {
        /// Short variant id for `_.variants.<id>`.
        id: VariantId,
        /// Exact-match conditions.
        conditions: Conditions,
        /// Numeric priority (defaults to `0`).
        priority: i64,
        /// Optional UI metadata.
        metadata: Option<Value>,
    },
    /// `sanity.action.variant.definition.edit`.
    DefinitionEdit {
        /// Short variant id.
        id: VariantId,
        /// Compiled patch over mutable fields (`conditions`, `priority`, `metadata`).
        patch: CompiledPatch,
        /// Optional optimistic concurrency guard on the definition's `_rev`.
        if_revision: Option<Rev>,
    },
    /// `sanity.action.variant.definition.delete`.
    DefinitionDelete {
        /// Short variant id.
        id: VariantId,
        /// Optional optimistic concurrency guard on the definition's `_rev`.
        if_revision: Option<Rev>,
    },
    /// A document-scoped variant lifecycle action (`sanity.action.document.variant.*`).
    Document(VariantDocumentAction),
}

impl VariantAction {
    /// Default priority for `sanity.action.variant.definition.create` when omitted (`ACTIONS.md`).
    pub const DEFAULT_PRIORITY: i64 = 0;

    /// Builds a [`Self::DefinitionCreate`], defaulting an omitted `priority` to
    /// [`Self::DEFAULT_PRIORITY`] (`0`).
    pub fn definition_create(
        id: VariantId,
        conditions: Conditions,
        priority: Option<i64>,
        metadata: Option<Value>,
    ) -> Self {
        Self::DefinitionCreate {
            id,
            conditions,
            priority: priority.unwrap_or(Self::DEFAULT_PRIORITY),
            metadata,
        }
    }

    /// Calls `visit` with every document id this action may read or write
    /// (definitions, variant documents, copy bases, edit seeds, and publish /
    /// unpublish targets), validating bundle and base-id rules through the same
    /// target resolver [`plan_variant`](crate::plan_variant) uses.
    ///
    /// An id may be visited more than once.
    ///
    /// Cost: `O(|variant_id| + |release_id| + |published_id|)`.
    pub fn for_each_id(&self, mut visit: impl FnMut(&DocumentId)) -> Result<(), VariantError> {
        match self {
            Self::DefinitionCreate { id, .. }
            | Self::DefinitionEdit { id, .. }
            | Self::DefinitionDelete { id, .. } => visit(&id.document_id()),
            Self::Document(doc) => ResolvedDocument::resolve(doc)?.for_each_id(visit),
        }
        Ok(())
    }
}

/// The two source forms of `sanity.action.document.variant.create`.
#[derive(Debug, Clone)]
pub enum VariantDocumentCreate {
    /// Form A: create from an explicit document body.
    Document {
        /// The client-supplied document body.
        document: Value,
    },
    /// Form B: copy content from an existing document.
    Copy {
        /// Source document id (`baseId`).
        base_id: DocumentId,
        /// Optional optimistic concurrency guard on `base_id`.
        if_base_revision: Option<Rev>,
    },
}

/// One typed document variant action (`sanity.action.document.variant.*`).
#[derive(Debug, Clone)]
pub enum VariantDocumentAction {
    /// `sanity.action.document.variant.create`.
    Create {
        /// Base published document id.
        published_id: DocumentId,
        /// Variant definition id.
        variant_id: VariantId,
        /// Target bundle (`Published`, `Drafts`, or a release).
        bundle: VariantBundle,
        /// How the initial body is supplied.
        source: VariantDocumentCreate,
    },
    /// `sanity.action.document.variant.edit`.
    Edit {
        /// Base published document id.
        published_id: DocumentId,
        /// Variant definition id.
        variant_id: VariantId,
        /// Target bundle (`Published`, `Drafts`, or a release).
        bundle: VariantBundle,
        /// Compiled patch to apply to the variant document.
        patch: CompiledPatch,
    },
    /// `sanity.action.document.variant.publish`.
    Publish {
        /// Base published document id.
        published_id: DocumentId,
        /// Variant definition id.
        variant_id: VariantId,
        /// Source bundle (`Drafts` or a release; `Published` is rejected by V1).
        bundle: VariantBundle,
        /// Optional optimistic concurrency guard on the source variant's `_rev`.
        if_version_revision: Option<Rev>,
        /// Optional optimistic concurrency guard on the target published variant's `_rev`.
        if_published_variant_revision: Option<Rev>,
    },
    /// `sanity.action.document.variant.unpublish`.
    Unpublish {
        /// Base published document id.
        published_id: DocumentId,
        /// Variant definition id.
        variant_id: VariantId,
        /// `Published` for hard unpublish; `Release(_)` for soft unpublish
        /// (`Drafts` is rejected by V1).
        bundle: VariantBundle,
    },
    /// `sanity.action.document.variant.delete`.
    Delete {
        /// Base published document id.
        published_id: DocumentId,
        /// Variant definition id.
        variant_id: VariantId,
        /// Bundle to delete from (`Published`, `Drafts`, or a release).
        bundle: VariantBundle,
        /// Whether to purge history (`purge`).
        history: DeleteHistory,
    },
}
