//! Pre-plan authorization for content variant definition and document actions
//! (M5 Task G2b; human review: auth).
//!
//! Enforces copy-from-base `read_access` checks (`document.variant.create`
//! copy, `document.variant.edit`, `document.variant.unpublish`) and pre-plan
//! write-grant checks before `RevisionMismatch`, `AlreadyExists`, or `NotFound`.

use std::collections::HashMap;

use liberty_core::Permission::Create;
use liberty_core::{DocumentId, VariantId};
use liberty_mutate::{
    StoredDocument, VariantAction, VariantBundle, VariantDocumentAction, VariantDocumentCreate,
    VariantError,
};

use super::grants::{WriteGrants, require_doc, require_id_possible};
use super::precheck::{BatchState, precheck_batch, precheck_delete_target, precheck_update_target};
use super::precheck_actions::precheck_action_publish;
use crate::documents::ReadAccess;
use crate::write::CommitError;

struct VariantCtx<'a, 's> {
    index: usize,
    state: &'a mut BatchState<'s>,
    grants: &'a WriteGrants,
    read_access: &'a ReadAccess,
}

impl VariantCtx<'_, '_> {
    fn map_err(&self, kind: VariantError) -> CommitError {
        CommitError::Variant {
            index: self.index,
            kind: Box::new(kind),
        }
    }

    fn doc_id(
        &self,
        bundle: &VariantBundle,
        published_id: &DocumentId,
        variant_id: &VariantId,
    ) -> Result<DocumentId, CommitError> {
        bundle
            .document_id(published_id, variant_id)
            .map_err(|kind| self.map_err(kind))
    }

    fn require_readable(&self, source_id: &DocumentId) -> Result<(), CommitError> {
        if let Some(src) = self.state.stored_unchanged(source_id)
            && !self
                .read_access
                .allows_stored_value(&source_id.to_string(), &src.body)?
        {
            return Err(self.map_err(VariantError::NotFound {
                id: source_id.clone(),
            }));
        }
        Ok(())
    }
}

pub(super) fn precheck_variants(
    actions: &[VariantAction],
    docs: &HashMap<DocumentId, StoredDocument>,
    grants: &WriteGrants,
    read_access: &ReadAccess,
) -> Result<(), CommitError> {
    precheck_batch(actions, docs, |index, action, state| {
        let mut ctx = VariantCtx {
            index,
            state,
            grants,
            read_access,
        };
        precheck_one_variant(&mut ctx, action)
    })
}

fn precheck_one_variant(
    ctx: &mut VariantCtx<'_, '_>,
    action: &VariantAction,
) -> Result<(), CommitError> {
    match action {
        VariantAction::DefinitionCreate { id, .. } => {
            let def_id = id.document_id();
            if let Some(existing) = ctx.state.stored_unchanged(&def_id) {
                require_doc(ctx.grants.create_grant(), &def_id, &existing.body, Create)?;
            } else {
                require_id_possible(ctx.grants.create_grant(), &def_id, Create)?;
            }
            ctx.state.mark_created_if_absent(&def_id);
            Ok(())
        }
        VariantAction::DefinitionEdit { id, .. } => {
            let def_id = id.document_id();
            precheck_update_target(&def_id, ctx.state, ctx.grants)
        }
        VariantAction::DefinitionDelete { id, .. } => {
            let def_id = id.document_id();
            precheck_update_target(&def_id, ctx.state, ctx.grants)?;
            ctx.state.mark_deleted(&def_id);
            Ok(())
        }
        VariantAction::Document(doc) => precheck_variant_doc(ctx, doc),
    }
}

fn precheck_variant_doc(
    ctx: &mut VariantCtx<'_, '_>,
    action: &VariantDocumentAction,
) -> Result<(), CommitError> {
    match action {
        VariantDocumentAction::Create {
            published_id,
            variant_id,
            bundle,
            source,
        } => {
            let target = ctx.doc_id(bundle, published_id, variant_id)?;
            precheck_variant_create(ctx, &target, source)
        }
        VariantDocumentAction::Edit {
            published_id,
            variant_id,
            bundle,
            ..
        } => {
            let target = ctx.doc_id(bundle, published_id, variant_id)?;
            precheck_variant_edit(ctx, &target, published_id, variant_id, bundle)
        }
        VariantDocumentAction::Publish {
            published_id,
            variant_id,
            bundle,
            ..
        } => {
            let source = ctx.doc_id(bundle, published_id, variant_id)?;
            let target = ctx.doc_id(&VariantBundle::Published, published_id, variant_id)?;
            precheck_action_publish(&source, &target, ctx.state, ctx.grants)
        }
        VariantDocumentAction::Unpublish {
            published_id,
            variant_id,
            bundle,
        } => precheck_variant_unpublish(ctx, published_id, variant_id, bundle),
        VariantDocumentAction::Delete {
            published_id,
            variant_id,
            bundle,
            history,
        } => {
            let target = ctx.doc_id(bundle, published_id, variant_id)?;
            precheck_delete_target(&target, *history, ctx.state, ctx.grants)
        }
    }
}

fn precheck_variant_create(
    ctx: &mut VariantCtx<'_, '_>,
    target: &DocumentId,
    source: &VariantDocumentCreate,
) -> Result<(), CommitError> {
    if let VariantDocumentCreate::Copy { base_id, .. } = source {
        ctx.require_readable(base_id)?;
    }
    require_id_possible(ctx.grants.create_grant(), target, Create)?;
    if let Some(existing) = ctx.state.stored_unchanged(target) {
        require_doc(ctx.grants.create_grant(), target, &existing.body, Create)?;
    }
    ctx.state.mark_created_if_absent(target);
    Ok(())
}

fn precheck_variant_edit(
    ctx: &mut VariantCtx<'_, '_>,
    target: &DocumentId,
    published_id: &DocumentId,
    variant_id: &VariantId,
    bundle: &VariantBundle,
) -> Result<(), CommitError> {
    if ctx.state.exists_now(target) {
        precheck_update_target(target, ctx.state, ctx.grants)?;
    } else {
        let seed = if matches!(bundle, VariantBundle::Published) {
            published_id.clone()
        } else {
            let pub_sibling = ctx.doc_id(&VariantBundle::Published, published_id, variant_id)?;
            if ctx.state.exists_now(&pub_sibling) {
                pub_sibling
            } else {
                published_id.clone()
            }
        };
        ctx.require_readable(&seed)?;
        require_id_possible(ctx.grants.create_grant(), target, Create)?;
        ctx.state.mark_created(target);
    }
    Ok(())
}

fn precheck_variant_unpublish(
    ctx: &mut VariantCtx<'_, '_>,
    published_id: &DocumentId,
    variant_id: &VariantId,
    bundle: &VariantBundle,
) -> Result<(), CommitError> {
    let pub_var = ctx.doc_id(&VariantBundle::Published, published_id, variant_id)?;
    match bundle {
        VariantBundle::Published => {
            precheck_update_target(&pub_var, ctx.state, ctx.grants)?;
            let draft_var = ctx.doc_id(&VariantBundle::Drafts, published_id, variant_id)?;
            if !ctx.state.exists_now(&draft_var) {
                ctx.require_readable(&pub_var)?;
                require_id_possible(ctx.grants.create_grant(), &draft_var, Create)?;
                ctx.state.mark_created(&draft_var);
            }
            ctx.state.mark_deleted(&pub_var);
        }
        VariantBundle::Release(_) => {
            let rel_var = ctx.doc_id(bundle, published_id, variant_id)?;
            ctx.require_readable(&pub_var)?;
            if ctx.state.exists_now(&rel_var) {
                precheck_update_target(&rel_var, ctx.state, ctx.grants)?;
            } else {
                require_id_possible(ctx.grants.create_grant(), &rel_var, Create)?;
                ctx.state.mark_created(&rel_var);
            }
        }
        VariantBundle::Drafts => {}
    }
    Ok(())
}
