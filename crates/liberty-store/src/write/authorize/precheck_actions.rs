//! Pre-plan authorization for document and version actions (M5 Task G2b;
//! human review: auth).
//!
//! Enforces copy-from-base `read_access` checks (`document.edit`,
//! `version.create` copy, `version.unpublish`, `document.unpublish`) and
//! pre-plan write-grant checks before `RevisionMismatch`, `AlreadyExists`,
//! `NotFound`, or `UnlistedDraft`.

use std::collections::HashMap;

use liberty_core::DocumentId;
use liberty_core::Permission::{Create, Update};
use liberty_mutate::{Action, ActionErrorKind, StoredDocument, VersionAction, VersionCreate};

use super::grants::{WriteGrants, require_doc, require_id_possible};
use super::precheck::{
    BatchState, precheck_batch, precheck_create_doc, precheck_delete_target, precheck_update_target,
};
use crate::documents::ReadAccess;
use crate::write::CommitError;

pub(super) fn precheck_actions(
    actions: &[Action],
    docs: &HashMap<DocumentId, StoredDocument>,
    grants: &WriteGrants,
    read_access: &ReadAccess,
) -> Result<(), CommitError> {
    precheck_batch(actions, docs, |index, action, state| {
        precheck_one_action(index, action, state, grants, read_access)
    })
}

fn precheck_one_action(
    index: usize,
    action: &Action,
    state: &mut BatchState<'_>,
    grants: &WriteGrants,
    read_access: &ReadAccess,
) -> Result<(), CommitError> {
    match action {
        Action::Create { document, .. } => {
            precheck_create_doc(document.id(), document.body(), state, grants)
        }
        Action::Edit {
            target, published, ..
        } => {
            if state.exists_now(target) {
                precheck_update_target(target, state, grants)?;
            } else {
                require_action_readable(index, published, target, state, read_access)?;
                require_id_possible(grants.create_grant(), target, Create)?;
                state.mark_created(target);
            }
            Ok(())
        }
        Action::Publish {
            source, published, ..
        } => precheck_action_publish(source, published, state, grants),
        Action::Unpublish { draft, published } => {
            precheck_update_target(published, state, grants)?;
            if !state.exists_now(draft) {
                require_action_readable(index, published, published, state, read_access)?;
                require_id_possible(grants.create_grant(), draft, Create)?;
                state.mark_created(draft);
            }
            state.mark_deleted(published);
            Ok(())
        }
        Action::Discard {
            target, history, ..
        } => precheck_delete_target(target, *history, state, grants),
        Action::Delete {
            published,
            include_drafts,
            history,
        } => {
            precheck_delete_target(published, *history, state, grants)?;
            for draft in include_drafts {
                precheck_delete_target(draft, *history, state, grants)?;
            }
            Ok(())
        }
        Action::ReplaceDraft {
            published,
            document,
        } => precheck_action_replace(index, published, document, state, grants, read_access),
        Action::Version(version) => {
            precheck_version_action(index, version, state, grants, read_access)
        }
    }
}

fn precheck_version_action(
    index: usize,
    action: &VersionAction,
    state: &mut BatchState<'_>,
    grants: &WriteGrants,
    read_access: &ReadAccess,
) -> Result<(), CommitError> {
    match action {
        VersionAction::Create(VersionCreate::Document { document, .. }) => {
            precheck_create_doc(document.id(), document.body(), state, grants)
        }
        VersionAction::Create(VersionCreate::Copy { base, version, .. }) => {
            require_action_readable(index, base, base, state, read_access)?;
            require_id_possible(grants.create_grant(), version, Create)?;
            if let Some(existing) = state.stored_unchanged(version) {
                require_doc(grants.create_grant(), version, &existing.body, Create)?;
            }
            state.mark_created_if_absent(version);
            Ok(())
        }
        VersionAction::Discard {
            version, history, ..
        } => precheck_delete_target(version, *history, state, grants),
        VersionAction::Replace { document } => {
            let id = document.id();
            precheck_update_target(id, state, grants)?;
            if state.docs.contains_key(id) {
                require_doc(grants.update_grant(), id, document.body(), Update)?;
            }
            Ok(())
        }
        VersionAction::Unpublish { version, published } => {
            require_action_readable(index, published, published, state, read_access)?;
            if state.exists_now(version) {
                precheck_update_target(version, state, grants)?;
            } else {
                require_id_possible(grants.create_grant(), version, Create)?;
                state.mark_created(version);
            }
            Ok(())
        }
    }
}

fn precheck_action_replace(
    index: usize,
    published: &DocumentId,
    document: &liberty_mutate::Document,
    state: &mut BatchState<'_>,
    grants: &WriteGrants,
    read_access: &ReadAccess,
) -> Result<(), CommitError> {
    let id = document.id();
    let body = document.body();
    if !state.exists_now(id) {
        require_action_readable(index, published, id, state, read_access)?;
    }
    if let Some(existing) = state.docs.get(id) {
        require_doc(grants.update_grant(), id, &existing.body, Update)?;
        require_doc(grants.update_grant(), id, body, Update)?;
    } else if !state.created.contains(id) {
        require_doc(grants.create_grant(), id, body, Create)?;
    }
    state.mark_created(id);
    Ok(())
}

pub(super) fn precheck_action_publish(
    source: &DocumentId,
    published: &DocumentId,
    state: &mut BatchState<'_>,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    precheck_update_target(source, state, grants)?;
    if let Some(existing) = state.stored_unchanged(published) {
        require_doc(grants.update_grant(), published, &existing.body, Update)?;
    } else if !state.created.contains(published) {
        require_id_possible(grants.create_grant(), published, Create)?;
    }
    state.mark_deleted(source);
    state.mark_created(published);
    Ok(())
}

fn require_action_readable(
    index: usize,
    source_id: &DocumentId,
    not_found_id: &DocumentId,
    state: &BatchState<'_>,
    read_access: &ReadAccess,
) -> Result<(), CommitError> {
    if let Some(src) = state.stored_unchanged(source_id)
        && !read_access.allows_stored_value(&source_id.to_string(), &src.body)?
    {
        return Err(CommitError::Action {
            index,
            kind: Box::new(ActionErrorKind::NotFound {
                id: not_found_id.clone(),
            }),
        });
    }
    Ok(())
}
