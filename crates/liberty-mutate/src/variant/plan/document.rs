//! Planners for `sanity.action.document.variant.{create,edit,publish,unpublish,delete}`
//! (`ACTIONS.md` §Variant Document Actions).

use liberty_core::{DocumentId, Rev};

use super::dispatch::{check_revision, read_doc, require_at_revision, require_doc};
use crate::action::strengthen;
use crate::variant::error::{VariantError, VariantPlanError};
use crate::variant::model::{VariantBundle, VariantDocumentCreate};
use crate::variant::system::{BodyOrigin, check_patch_paths, rewrite_variant_body};
use crate::variant::targets::{DocContext, ResolvedDocument, ScopedDoc};
use crate::{
    CompiledPatch, Delete, DeleteHistory, Document, Mutation, NewDocument, RevisionMismatch,
    StoredDocument, Target, TxnSource,
};

pub(super) fn plan_document<S: TxnSource>(
    source: &mut S,
    doc: ResolvedDocument<'_>,
) -> Result<Vec<Mutation>, VariantPlanError<S::Error>> {
    match doc {
        ResolvedDocument::Create {
            ctx,
            bundle,
            target,
            source: create_src,
        } => plan_create(source, &ctx, bundle, target, create_src),
        ResolvedDocument::Edit {
            ctx,
            bundle,
            target,
            published_sibling,
            patch,
        } => plan_edit(
            source,
            &ctx,
            bundle,
            target,
            published_sibling.as_ref(),
            patch,
        ),
        ResolvedDocument::Publish {
            ctx,
            source_id,
            target,
            if_version_revision,
            if_published_variant_revision,
        } => plan_publish(
            source,
            &ctx,
            source_id,
            target,
            if_version_revision,
            if_published_variant_revision,
        ),
        ResolvedDocument::UnpublishHard {
            ctx,
            pub_var_id,
            draft,
        } => plan_unpublish_hard(source, &ctx, pub_var_id, &draft),
        ResolvedDocument::UnpublishSoft {
            ctx,
            bundle,
            pub_var_id,
            rel,
        } => plan_unpublish_soft(source, &ctx, bundle, &pub_var_id, &rel),
        ResolvedDocument::Delete {
            def_id,
            target_id,
            history,
        } => plan_delete(source, &def_id, target_id, history),
    }
}

fn plan_create<S: TxnSource>(
    source: &mut S,
    ctx: &DocContext<'_>,
    bundle: &VariantBundle,
    target: ScopedDoc,
    create_src: &VariantDocumentCreate,
) -> Result<Vec<Mutation>, VariantPlanError<S::Error>> {
    let _def = require_doc(source, &ctx.definition)?;
    let vt = ctx.variant_target(bundle, &target);
    let doc = match create_src {
        VariantDocumentCreate::Document { document } => {
            if read_doc(source, &target.id)?.is_some() {
                return Err(VariantError::AlreadyExists { id: target.id }.into());
            }
            let body = rewrite_variant_body(document, vt, BodyOrigin::Client, false)?;
            Document::from_client(body).map_err(VariantError::from)?
        }
        VariantDocumentCreate::Copy {
            base_id,
            if_base_revision,
        } => {
            let base = require_at_revision(source, base_id, if_base_revision.as_ref())?;
            if read_doc(source, &target.id)?.is_some() {
                return Err(VariantError::AlreadyExists { id: target.id }.into());
            }
            let body = rewrite_variant_body(&base.body, vt, BodyOrigin::Derived, false)?;
            Document::new(body).map_err(VariantError::from)?
        }
    };
    Ok(vec![Mutation::Create(NewDocument::from(doc))])
}

fn plan_edit<S: TxnSource>(
    source: &mut S,
    ctx: &DocContext<'_>,
    bundle: &VariantBundle,
    target: ScopedDoc,
    published_sibling: Option<&DocumentId>,
    patch: &CompiledPatch,
) -> Result<Vec<Mutation>, VariantPlanError<S::Error>> {
    let _def = require_doc(source, &ctx.definition)?;
    check_patch_paths(patch, crate::path::is_mutable_document_expr)?;

    if let Some(stored) = read_doc(source, &target.id)? {
        check_revision(&target.id, &stored.rev, patch.if_revision_id())?;
        let retargeted = patch.retarget(target.id, patch.if_revision_id().cloned());
        return Ok(vec![Mutation::Patch(retargeted)]);
    }
    if let Err(mismatch) = RevisionMismatch::check(None, patch.if_revision_id()) {
        return Err(VariantError::RevisionMismatch {
            id: target.id,
            mismatch,
        }
        .into());
    }
    let seed = find_edit_seed(source, ctx.published, published_sibling)?.ok_or_else(|| {
        VariantError::NotFound {
            id: target.id.clone(),
        }
    })?;
    let vt = ctx.variant_target(bundle, &target);
    let seed_body = rewrite_variant_body(&seed.body, vt, BodyOrigin::Derived, false)?;
    let seed_doc = Document::new(seed_body).map_err(VariantError::from)?;
    let retargeted = patch.retarget(target.id, None);
    Ok(vec![
        Mutation::Create(NewDocument::from(seed_doc)),
        Mutation::Patch(retargeted),
    ])
}

fn find_edit_seed<S: TxnSource>(
    source: &mut S,
    published_id: &DocumentId,
    published_sibling: Option<&DocumentId>,
) -> Result<Option<StoredDocument>, VariantPlanError<S::Error>> {
    if let Some(pub_var_id) = published_sibling
        && let Some(sibling) = read_doc(source, pub_var_id)?
    {
        return Ok(Some(sibling));
    }
    read_doc(source, published_id)
}

fn plan_publish<S: TxnSource>(
    source: &mut S,
    ctx: &DocContext<'_>,
    source_id: DocumentId,
    target: ScopedDoc,
    if_version_revision: Option<&Rev>,
    if_published_variant_revision: Option<&Rev>,
) -> Result<Vec<Mutation>, VariantPlanError<S::Error>> {
    let _def = require_doc(source, &ctx.definition)?;
    let src = require_at_revision(source, &source_id, if_version_revision)?;
    if if_published_variant_revision.is_some() {
        let current = read_doc(source, &target.id)?.map(|doc| doc.rev);
        if let Err(mismatch) =
            RevisionMismatch::check(current.as_ref(), if_published_variant_revision)
        {
            return Err(VariantError::RevisionMismatch {
                id: target.id,
                mismatch,
            }
            .into());
        }
    }
    let strengthened = strengthen(&src.body);
    let content = strengthened.as_ref().unwrap_or(&src.body);
    let vt = ctx.variant_target(&VariantBundle::Published, &target);
    let body = rewrite_variant_body(content, vt, BodyOrigin::Derived, false)?;
    let target_doc = Document::new(body).map_err(VariantError::from)?;
    Ok(vec![
        Mutation::CreateOrReplace(target_doc),
        Mutation::Delete(Delete {
            target: Target::Id(source_id),
            if_revision_id: if_version_revision.cloned(),
            history: DeleteHistory::Keep,
        }),
    ])
}

fn plan_unpublish_hard<S: TxnSource>(
    source: &mut S,
    ctx: &DocContext<'_>,
    pub_var_id: DocumentId,
    draft: &ScopedDoc,
) -> Result<Vec<Mutation>, VariantPlanError<S::Error>> {
    let _def = require_doc(source, &ctx.definition)?;
    let pub_doc = require_doc(source, &pub_var_id)?;
    let mut mutations = vec![Mutation::Delete(Delete {
        target: Target::Id(pub_var_id),
        if_revision_id: None,
        history: DeleteHistory::Keep,
    })];
    if read_doc(source, &draft.id)?.is_none() {
        let vt = ctx.variant_target(&VariantBundle::Drafts, draft);
        let body = rewrite_variant_body(&pub_doc.body, vt, BodyOrigin::Derived, false)?;
        let draft_doc = Document::new(body).map_err(VariantError::from)?;
        mutations.push(Mutation::Create(NewDocument::from(draft_doc)));
    }
    Ok(mutations)
}

fn plan_unpublish_soft<S: TxnSource>(
    source: &mut S,
    ctx: &DocContext<'_>,
    bundle: &VariantBundle,
    pub_var_id: &DocumentId,
    rel: &ScopedDoc,
) -> Result<Vec<Mutation>, VariantPlanError<S::Error>> {
    let _def = require_doc(source, &ctx.definition)?;
    let pub_doc = require_doc(source, pub_var_id)?;
    let base_body = read_doc(source, &rel.id)?.map_or(pub_doc.body, |doc| doc.body);
    let vt = ctx.variant_target(bundle, rel);
    let body = rewrite_variant_body(&base_body, vt, BodyOrigin::Derived, true)?;
    let rel_doc = Document::new(body).map_err(VariantError::from)?;
    Ok(vec![Mutation::CreateOrReplace(rel_doc)])
}

fn plan_delete<S: TxnSource>(
    source: &mut S,
    def_id: &DocumentId,
    target_id: DocumentId,
    history: DeleteHistory,
) -> Result<Vec<Mutation>, VariantPlanError<S::Error>> {
    let _def = require_doc(source, def_id)?;
    let _existing = require_doc(source, &target_id)?;
    Ok(vec![Mutation::Delete(Delete {
        target: Target::Id(target_id),
        if_revision_id: None,
        history,
    })])
}
