//! Pre-plan write-grant checks for content release commits (M5 Task G2b;
//! human review: auth).
//!
//! Runs before `resolve_unarchives` / `plan_all_actions` so ungranted callers
//! receive 403 `insufficientPermissionsError` instead of 409/404/200 existence,
//! transition, or `_rev` oracles (including `release.import { ifExists: Ignore }`
//! no-ops and `release.unarchive` on an active release).

use std::collections::HashMap;

use liberty_core::DocumentId;
use liberty_core::Permission::{Create, Update};
use liberty_mutate::{ReleaseAction, ReleaseIfExists, StoredDocument};
use liberty_value::Value;

use super::grants::{WriteGrants, require_doc, require_id_possible};
use super::precheck::{BatchState, precheck_batch, precheck_update_target};
use crate::error::StoreError;
use crate::release::release_doc_id;
use crate::write::{CommitError, ReleaseBatch};

/// Enforces pre-plan write grants on every release action's `_.releases.<id>`
/// document before release planning or unarchive history preview can emit
/// `AlreadyExists`, `NotFound`, `RevisionMismatch`, `InvalidTransition`, or a
/// `ReleaseIfExists::Ignore` no-op.
pub(crate) fn precheck_release(
    batch: &ReleaseBatch,
    docs: &HashMap<DocumentId, StoredDocument>,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    if !grants.requires_document_checks()? {
        return Ok(());
    }
    precheck_batch(batch.actions(), docs, |_, action, state| {
        precheck_one_release(action, state, grants)
    })
}

/// Checks `update` permission on one release document before locked-path
/// unarchive history preview (`pre_resolve_one`).
pub(crate) fn precheck_unarchive_doc(
    doc_id: &DocumentId,
    existing: Option<&StoredDocument>,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    if !grants.requires_document_checks()? {
        return Ok(());
    }
    if let Some(doc) = existing {
        require_doc(grants.update_grant(), doc_id, &doc.body, Update)
    } else {
        require_id_possible(grants.update_grant(), doc_id, Update)
    }
}

fn precheck_one_release(
    action: &ReleaseAction,
    state: &mut BatchState<'_>,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    let doc_id: DocumentId = release_doc_id(action.release_id())
        .parse()
        .map_err(|error| {
            tracing::error!(%error, "release doc id failed validation");
            StoreError::Invariant("release doc id failed validation")
        })?;
    match action {
        ReleaseAction::Create { .. } => {
            if let Some(existing) = state.stored_unchanged(&doc_id) {
                require_doc(grants.create_grant(), &doc_id, &existing.body, Create)?;
            } else {
                require_id_possible(grants.create_grant(), &doc_id, Create)?;
            }
            state.mark_created_if_absent(&doc_id);
        }
        ReleaseAction::Import {
            document,
            if_exists,
            ..
        } => precheck_release_import(&doc_id, document, *if_exists, state, grants)?,
        ReleaseAction::Edit { .. }
        | ReleaseAction::Publish { .. }
        | ReleaseAction::Archive { .. }
        | ReleaseAction::Unarchive { .. }
        | ReleaseAction::Schedule { .. }
        | ReleaseAction::Unschedule { .. } => {
            precheck_update_target(&doc_id, state, grants)?;
        }
        ReleaseAction::Delete { .. } => {
            precheck_update_target(&doc_id, state, grants)?;
            state.mark_deleted(&doc_id);
        }
    }
    Ok(())
}

fn precheck_release_import(
    doc_id: &DocumentId,
    document: &Value,
    if_exists: ReleaseIfExists,
    state: &mut BatchState<'_>,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    if let Some(existing) = state.stored_unchanged(doc_id) {
        match if_exists {
            ReleaseIfExists::Replace => {
                require_doc(grants.update_grant(), doc_id, &existing.body, Update)?;
                require_doc(grants.update_grant(), doc_id, document, Update)?;
                state.mark_created(doc_id);
            }
            ReleaseIfExists::Fail | ReleaseIfExists::Ignore => {
                require_doc(grants.create_grant(), doc_id, &existing.body, Create)?;
                require_doc(grants.create_grant(), doc_id, document, Create)?;
            }
        }
    } else if !state.created.contains(doc_id) {
        require_doc(grants.create_grant(), doc_id, document, Create)?;
        state.mark_created(doc_id);
    }
    Ok(())
}
