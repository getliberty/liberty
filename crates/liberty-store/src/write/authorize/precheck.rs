//! Pre-plan write-grant, copy-from-base read-grant, and `system.group` checks
//! executed right after `parse_rows` and BEFORE planning can return 409/400/200
//! (M5 Task G2b; human review: auth).
//!
//! Closes existence and `_rev` oracles (`RevisionMismatch`, `AlreadyExists`,
//! `NotFound`, `UnlistedDraft`, and no-op `delete`/`createIfNotExists`) as well
//! as cross-tenant copy-from-base exfiltration on actions and variants.

use std::collections::{HashMap, HashSet};

use liberty_core::DocumentId;
use liberty_core::Permission::{Create, EditHistory, Update};
use liberty_mutate::{DeleteHistory, Mutation, NewId, StoredDocument, Target};

use super::grants::{
    WriteGrants, deny_dataset_write, deny_edit_history, reject_system_group_id,
    reject_system_group_prefix, require_doc, require_id_possible,
};
use super::precheck_actions::precheck_actions;
use super::precheck_variants::precheck_variants;
use crate::documents::ReadAccess;
use crate::write::{CommitBody, CommitError};

/// Tracks document presence across a multi-step batch relative to the
/// pre-commit snapshot `docs`.
pub(super) struct BatchState<'a> {
    pub(super) docs: &'a HashMap<DocumentId, StoredDocument>,
    pub(super) created: HashSet<DocumentId>,
    pub(super) deleted: HashSet<DocumentId>,
}

impl<'a> BatchState<'a> {
    pub(super) fn new(docs: &'a HashMap<DocumentId, StoredDocument>) -> Self {
        Self {
            docs,
            created: HashSet::new(),
            deleted: HashSet::new(),
        }
    }

    pub(super) fn exists_now(&self, id: &DocumentId) -> bool {
        self.created.contains(id) || (self.docs.contains_key(id) && !self.deleted.contains(id))
    }

    pub(super) fn stored_unchanged(&self, id: &DocumentId) -> Option<&'a StoredDocument> {
        if self.created.contains(id) || self.deleted.contains(id) {
            None
        } else {
            self.docs.get(id)
        }
    }

    pub(super) fn mark_created(&mut self, id: &DocumentId) {
        self.deleted.remove(id);
        self.created.insert(id.clone());
    }

    /// Marks `id` as created by this batch ONLY when it does not already exist
    /// (so no-op `createIfNotExists` / `ifExists: ignore` never mask a pre-existing
    /// stored document from later read/write grant checks in the same batch).
    pub(super) fn mark_created_if_absent(&mut self, id: &DocumentId) {
        if !self.exists_now(id) {
            self.mark_created(id);
        }
    }

    pub(super) fn mark_deleted(&mut self, id: &DocumentId) {
        self.created.remove(id);
        self.deleted.insert(id.clone());
    }
}

/// Runs unconditional `system.group` refusal, copy-from-base `read_access`
/// enforcement, and pre-plan write-grant checks over `body` and `docs`.
pub(crate) fn precheck_commit(
    body: &CommitBody,
    docs: &HashMap<DocumentId, StoredDocument>,
    grants: &WriteGrants,
    read_access: &ReadAccess,
) -> Result<(), CommitError> {
    reject_body_system_groups(body)?;
    if grants.is_allow_all() && matches!(read_access, ReadAccess::All) {
        return Ok(());
    }
    if grants.is_deny_all() {
        return Err(deny_dataset_write());
    }
    match body {
        CommitBody::Mutations(batch) => precheck_mutations(batch.mutations(), docs, grants),
        CommitBody::Actions(batch) => precheck_actions(batch.actions(), docs, grants, read_access),
        CommitBody::Variant(batch) => precheck_variants(batch.actions(), docs, grants, read_access),
        CommitBody::Release(_) => Ok(()),
    }
}

fn reject_body_system_groups(body: &CommitBody) -> Result<(), CommitError> {
    match body {
        CommitBody::Mutations(batch) => {
            for mutation in batch.mutations() {
                reject_mutation_system_group(mutation)?;
            }
        }
        CommitBody::Actions(batch) => {
            for action in batch.actions() {
                let mut err = None;
                action.for_each_id(|id| {
                    if err.is_none()
                        && let Err(e) = reject_system_group_id(id)
                    {
                        err = Some(e);
                    }
                });
                if let Some(e) = err {
                    return Err(e);
                }
            }
        }
        CommitBody::Variant(batch) => {
            for (index, action) in batch.actions().iter().enumerate() {
                let mut err = None;
                action
                    .for_each_id(|id| {
                        if err.is_none()
                            && let Err(e) = reject_system_group_id(id)
                        {
                            err = Some(e);
                        }
                    })
                    .map_err(|kind| CommitError::Variant {
                        index,
                        kind: Box::new(kind),
                    })?;
                if let Some(e) = err {
                    return Err(e);
                }
            }
        }
        CommitBody::Release(_) => {}
    }
    Ok(())
}

fn reject_mutation_system_group(mutation: &Mutation) -> Result<(), CommitError> {
    match mutation {
        Mutation::Create(doc) => match doc.id() {
            NewId::Given(id) => reject_system_group_id(id),
            NewId::Prefix(prefix) => reject_system_group_prefix(prefix.as_str()),
            NewId::Generated => Ok(()),
        },
        Mutation::CreateOrReplace(doc) | Mutation::CreateIfNotExists(doc) => {
            reject_system_group_id(doc.id())
        }
        Mutation::Delete(del) => match &del.target {
            Target::Id(id) => reject_system_group_id(id),
            Target::Query { .. } => Ok(()),
        },
        Mutation::Patch(patch) => match patch.target() {
            Target::Id(id) => reject_system_group_id(id),
            Target::Query { .. } => Ok(()),
        },
    }
}

fn precheck_mutations(
    mutations: &[Mutation],
    docs: &HashMap<DocumentId, StoredDocument>,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    if grants.is_allow_all() {
        return Ok(());
    }
    precheck_batch(mutations, docs, |_, mutation, state| {
        precheck_one_mutation(mutation, state, grants)
    })
}

/// Runs `check_one` over each indexed item in `items` against a fresh
/// [`BatchState`] seeded with `docs`.
pub(super) fn precheck_batch<A>(
    items: &[A],
    docs: &HashMap<DocumentId, StoredDocument>,
    mut check_one: impl FnMut(usize, &A, &mut BatchState<'_>) -> Result<(), CommitError>,
) -> Result<(), CommitError> {
    let mut state = BatchState::new(docs);
    for (index, item) in items.iter().enumerate() {
        check_one(index, item, &mut state)?;
    }
    Ok(())
}

/// Prechecks a document create (`Mutation::Create`, `CreateIfNotExists`,
/// `Action::Create`, `VersionCreate::Document`): checks `create` on the new
/// body and, when an unchanged stored document exists at `id`, on its body too.
pub(super) fn precheck_create_doc(
    id: &DocumentId,
    body: &liberty_value::Value,
    state: &mut BatchState<'_>,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    require_doc(grants.create_grant(), id, body, Create)?;
    if let Some(existing) = state.stored_unchanged(id) {
        require_doc(grants.create_grant(), id, &existing.body, Create)?;
    }
    state.mark_created_if_absent(id);
    Ok(())
}

fn precheck_one_mutation(
    mutation: &Mutation,
    state: &mut BatchState<'_>,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    match mutation {
        Mutation::Create(doc) => precheck_create(doc, state, grants),
        Mutation::CreateIfNotExists(doc) => {
            precheck_create_doc(doc.id(), doc.body(), state, grants)
        }
        Mutation::CreateOrReplace(doc) => {
            let id = doc.id();
            if let Some(existing) = state.docs.get(id) {
                require_doc(grants.update_grant(), id, &existing.body, Update)?;
                require_doc(grants.update_grant(), id, doc.body(), Update)?;
            } else if !state.created.contains(id) {
                require_doc(grants.create_grant(), id, doc.body(), Create)?;
            }
            state.mark_created(id);
            Ok(())
        }
        Mutation::Patch(patch) => match patch.target() {
            Target::Id(id) => precheck_update_target(id, state, grants),
            Target::Query { .. } => Ok(()),
        },
        Mutation::Delete(del) => match &del.target {
            Target::Id(id) => precheck_delete_target(id, del.history, state, grants),
            Target::Query { .. } => Ok(()),
        },
    }
}

fn precheck_create(
    doc: &liberty_mutate::NewDocument,
    state: &mut BatchState<'_>,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    match doc.id() {
        NewId::Given(id) => precheck_create_doc(id, doc.body(), state, grants)?,
        NewId::Prefix(prefix) => {
            let probe = format!("{prefix}x");
            if let Ok(id) = probe.parse::<DocumentId>() {
                require_id_possible(grants.create_grant(), &id, Create)?;
            }
        }
        NewId::Generated => {
            if let Ok(id) = "x".parse::<DocumentId>() {
                require_id_possible(grants.create_grant(), &id, Create)?;
            }
        }
    }
    Ok(())
}

pub(super) fn precheck_update_target(
    id: &DocumentId,
    state: &BatchState<'_>,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    if state.created.contains(id) {
        return Ok(());
    }
    if let Some(existing) = state.docs.get(id) {
        require_doc(grants.update_grant(), id, &existing.body, Update)
    } else {
        require_id_possible(grants.update_grant(), id, Update)
    }
}

pub(super) fn precheck_delete_target(
    id: &DocumentId,
    history: DeleteHistory,
    state: &mut BatchState<'_>,
    grants: &WriteGrants,
) -> Result<(), CommitError> {
    if !state.created.contains(id) {
        if let Some(existing) = state.docs.get(id) {
            require_doc(grants.update_grant(), id, &existing.body, Update)?;
            if history == DeleteHistory::Purge {
                require_doc(grants.edit_history_grant(), id, &existing.body, EditHistory)?;
            }
        } else {
            require_id_possible(grants.update_grant(), id, Update)?;
            if history == DeleteHistory::Purge && !grants.edit_history_grant().is_allow_all() {
                return Err(deny_edit_history());
            }
        }
    } else if history == DeleteHistory::Purge && !grants.edit_history_grant().is_allow_all() {
        return Err(deny_edit_history());
    }
    state.mark_deleted(id);
    Ok(())
}
