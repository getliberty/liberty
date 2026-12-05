//! Single-source-of-truth target resolution for [`VariantDocumentAction`].
//!
//! Both [`crate::variant::plan_variant`] and [`crate::VariantAction::for_each_id`]
//! resolve document ids, opaque scope hashes, and bundle validity through
//! [`ResolvedDocument::resolve`], so read-set prefetching, family locking, and
//! execution cannot drift.

use liberty_core::{DocumentId, ReleaseId, Rev, VariantId};

use super::error::VariantError;
use super::model::{VariantBundle, VariantDocumentAction, VariantDocumentCreate};
use super::scope::variant_target;
use super::system::VariantTarget;
use crate::{CompiledPatch, DeleteHistory};

/// A variant document id paired with its already-hashed opaque `scopeId`.
pub(super) struct ScopedDoc {
    pub(super) id: DocumentId,
    pub(super) scope: ReleaseId,
}

/// Shared identity context for document variant actions.
pub(super) struct DocContext<'a> {
    pub(super) definition: DocumentId,
    pub(super) published: &'a DocumentId,
    pub(super) variant: &'a VariantId,
}

impl DocContext<'_> {
    pub(super) fn variant_target<'b>(
        &'b self,
        bundle: &'b VariantBundle,
        doc: &'b ScopedDoc,
    ) -> VariantTarget<'b> {
        VariantTarget {
            published_id: self.published,
            variant_id: self.variant,
            bundle,
            scope: &doc.scope,
            doc_id: &doc.id,
        }
    }
}

/// Resolved targets and payload references for a `document.variant.*` action.
pub(super) enum ResolvedDocument<'a> {
    Create {
        ctx: DocContext<'a>,
        bundle: &'a VariantBundle,
        target: ScopedDoc,
        source: &'a VariantDocumentCreate,
    },
    Edit {
        ctx: DocContext<'a>,
        bundle: &'a VariantBundle,
        target: ScopedDoc,
        published_sibling: Option<DocumentId>,
        patch: &'a CompiledPatch,
    },
    Publish {
        ctx: DocContext<'a>,
        source_id: DocumentId,
        target: ScopedDoc,
        if_version_revision: Option<&'a Rev>,
        if_published_variant_revision: Option<&'a Rev>,
    },
    UnpublishHard {
        ctx: DocContext<'a>,
        pub_var_id: DocumentId,
        draft: ScopedDoc,
    },
    UnpublishSoft {
        ctx: DocContext<'a>,
        bundle: &'a VariantBundle,
        pub_var_id: DocumentId,
        rel: ScopedDoc,
    },
    Delete {
        def_id: DocumentId,
        target_id: DocumentId,
        history: DeleteHistory,
    },
}

impl<'a> ResolvedDocument<'a> {
    /// Validates `doc`'s bundle and published-id rules and computes every
    /// document id and opaque scope hash it will read or write.
    ///
    /// Cost: `O(|variant_id| + |release_id| + |published_id|)`.
    pub(super) fn resolve(doc: &'a VariantDocumentAction) -> Result<Self, VariantError> {
        match doc {
            VariantDocumentAction::Create {
                published_id,
                variant_id,
                bundle,
                source,
            } => Ok(Self::Create {
                target: scoped(published_id, variant_id, bundle)?,
                ctx: doc_ctx(published_id, variant_id),
                bundle,
                source,
            }),
            VariantDocumentAction::Edit {
                published_id,
                variant_id,
                bundle,
                patch,
            } => resolve_edit(published_id, variant_id, bundle, patch),
            VariantDocumentAction::Publish {
                published_id,
                variant_id,
                bundle,
                if_version_revision,
                if_published_variant_revision,
            } => resolve_publish(
                published_id,
                variant_id,
                bundle,
                if_version_revision.as_ref(),
                if_published_variant_revision.as_ref(),
            ),
            VariantDocumentAction::Unpublish {
                published_id,
                variant_id,
                bundle,
            } => resolve_unpublish(published_id, variant_id, bundle),
            VariantDocumentAction::Delete {
                published_id,
                variant_id,
                bundle,
                history,
            } => Ok(Self::Delete {
                target_id: bundle.document_id(published_id, variant_id)?,
                def_id: variant_id.document_id(),
                history: *history,
            }),
        }
    }

    fn definition_id(&self) -> &DocumentId {
        match self {
            Self::Create { ctx, .. }
            | Self::Edit { ctx, .. }
            | Self::Publish { ctx, .. }
            | Self::UnpublishHard { ctx, .. }
            | Self::UnpublishSoft { ctx, .. } => &ctx.definition,
            Self::Delete { def_id, .. } => def_id,
        }
    }

    /// Visits every document id this action may read or write, in a
    /// deterministic order (an id may be visited more than once).
    pub(super) fn for_each_id(&self, mut visit: impl FnMut(&DocumentId)) {
        visit(self.definition_id());
        match self {
            Self::Create { target, source, .. } => {
                visit(&target.id);
                if let VariantDocumentCreate::Copy { base_id, .. } = source {
                    visit(base_id);
                }
            }
            Self::Edit {
                ctx,
                target,
                published_sibling,
                ..
            } => {
                visit(&target.id);
                visit(ctx.published);
                if let Some(sibling) = published_sibling {
                    visit(sibling);
                }
            }
            Self::Publish {
                source_id, target, ..
            } => {
                visit(source_id);
                visit(&target.id);
            }
            Self::UnpublishHard {
                pub_var_id, draft, ..
            } => {
                visit(pub_var_id);
                visit(&draft.id);
            }
            Self::UnpublishSoft {
                pub_var_id, rel, ..
            } => {
                visit(pub_var_id);
                visit(&rel.id);
            }
            Self::Delete { target_id, .. } => visit(target_id),
        }
    }
}

fn scoped(
    published_id: &DocumentId,
    variant_id: &VariantId,
    bundle: &VariantBundle,
) -> Result<ScopedDoc, VariantError> {
    let (scope, id) = variant_target(published_id, variant_id, bundle)?;
    Ok(ScopedDoc { id, scope })
}

fn doc_ctx<'a>(published: &'a DocumentId, variant: &'a VariantId) -> DocContext<'a> {
    DocContext {
        definition: variant.document_id(),
        published,
        variant,
    }
}

fn resolve_edit<'a>(
    published_id: &'a DocumentId,
    variant_id: &'a VariantId,
    bundle: &'a VariantBundle,
    patch: &'a CompiledPatch,
) -> Result<ResolvedDocument<'a>, VariantError> {
    let target = scoped(published_id, variant_id, bundle)?;
    let published_sibling = (!matches!(bundle, VariantBundle::Published))
        .then(|| VariantBundle::Published.document_id(published_id, variant_id))
        .transpose()?;
    Ok(ResolvedDocument::Edit {
        ctx: doc_ctx(published_id, variant_id),
        bundle,
        target,
        published_sibling,
        patch,
    })
}

fn resolve_publish<'a>(
    published_id: &'a DocumentId,
    variant_id: &'a VariantId,
    bundle: &'a VariantBundle,
    if_version_revision: Option<&'a Rev>,
    if_published_variant_revision: Option<&'a Rev>,
) -> Result<ResolvedDocument<'a>, VariantError> {
    if matches!(bundle, VariantBundle::Published) {
        return Err(VariantError::InvalidBundle {
            bundle_id: "published".to_owned(),
        });
    }
    Ok(ResolvedDocument::Publish {
        source_id: bundle.document_id(published_id, variant_id)?,
        target: scoped(published_id, variant_id, &VariantBundle::Published)?,
        ctx: doc_ctx(published_id, variant_id),
        if_version_revision,
        if_published_variant_revision,
    })
}

fn resolve_unpublish<'a>(
    published_id: &'a DocumentId,
    variant_id: &'a VariantId,
    bundle: &'a VariantBundle,
) -> Result<ResolvedDocument<'a>, VariantError> {
    match bundle {
        VariantBundle::Drafts => Err(VariantError::InvalidBundle {
            bundle_id: "drafts".to_owned(),
        }),
        VariantBundle::Published => Ok(ResolvedDocument::UnpublishHard {
            pub_var_id: VariantBundle::Published.document_id(published_id, variant_id)?,
            draft: scoped(published_id, variant_id, &VariantBundle::Drafts)?,
            ctx: doc_ctx(published_id, variant_id),
        }),
        VariantBundle::Release(_) => Ok(ResolvedDocument::UnpublishSoft {
            pub_var_id: VariantBundle::Published.document_id(published_id, variant_id)?,
            rel: scoped(published_id, variant_id, bundle)?,
            ctx: doc_ctx(published_id, variant_id),
            bundle,
        }),
    }
}
