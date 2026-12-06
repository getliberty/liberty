//! Resolves pre-archive document revisions for `ReleaseAction::Unarchive`
//! actions and extends the snapshot's loaded docs, monotonic clock, and body
//! byte accounting.

use std::collections::{BTreeSet, HashMap};

use liberty_core::{DocumentId, Rev, Timestamp};
use liberty_mutate::{ReleaseAction, ReleaseView, plan_release};
use liberty_value::Value;
use sqlx::PgExecutor;

use super::plan_task::{LoadedView, current_timestamp};
use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::release::unarchive::restore_archived_versions;
use crate::release::view::release_doc_id;
use crate::store::Store;
use crate::write::{
    CommitBytes, CommitError, ReadSet, WriteGrants, parse_rows, precheck_unarchive_doc, read,
};

/// Pre-resolved history documents for one `ReleaseAction::Unarchive` action,
/// fetched before acquiring the Tier 2a advisory lock so history reads never
/// hold the dataset release-limit lock.
pub(super) struct PreResolvedAction {
    release_doc_id: DocumentId,
    expected_rev: Option<Rev>,
    extra_ids: Vec<DocumentId>,
    restored: Vec<Value>,
}

/// Pre-resolved history state across all `Unarchive` actions in a batch.
pub(super) struct PreResolvedUnarchives {
    by_action: HashMap<usize, PreResolvedAction>,
}

impl PreResolvedUnarchives {
    pub(super) fn empty() -> Self {
        Self {
            by_action: HashMap::new(),
        }
    }
}

pub(super) async fn resolve_unarchives(
    store: &Store,
    ds: &DatasetHandle,
    actions: &[ReleaseAction],
    loaded: &mut LoadedView,
) -> Result<HashMap<usize, Vec<Value>>, CommitError> {
    let mut restored_map = HashMap::new();
    let mut extra_ids = BTreeSet::new();
    let mut extra_bases = BTreeSet::new();

    for (index, action) in actions.iter().enumerate() {
        if !matches!(action, ReleaseAction::Unarchive { .. }) {
            continue;
        }
        let doc_id = parse_release_id(action)?;
        let Some(release_doc) = loaded.docs.get(&doc_id) else {
            continue;
        };
        let needs_history = preview_unarchive_history(index, action, release_doc, loaded.now)?;
        if needs_history.is_empty() {
            continue;
        }
        let restored =
            restore_archived_versions(store, ds, &release_doc.rev, &needs_history).await?;
        for doc in &restored {
            loaded.body_bytes = loaded.body_bytes.saturating_add(approx_value_bytes(doc));
        }
        collect_extra_targets(&needs_history, &mut extra_ids, &mut extra_bases);
        restored_map.insert(index, restored);
    }

    if !extra_ids.is_empty() {
        store
            .writer
            .write_pool
            .run(async |conn| {
                load_extra_family_rows(conn, ds.id, extra_ids, extra_bases, loaded).await
            })
            .await?;
    }
    Ok(restored_map)
}

/// Resolves `Unarchive` history documents BEFORE opening a Tier 2a locked
/// transaction so the advisory lock is never held across history lookups.
pub(super) async fn pre_resolve_unarchives(
    store: &Store,
    ds: &DatasetHandle,
    actions: &[ReleaseAction],
    write_grants: &WriteGrants,
) -> Result<PreResolvedUnarchives, CommitError> {
    let unarchive_ids: BTreeSet<String> = actions
        .iter()
        .filter(|a| matches!(a, ReleaseAction::Unarchive { .. }))
        .map(|a| release_doc_id(a.release_id()))
        .collect();
    if unarchive_ids.is_empty() {
        return Ok(PreResolvedUnarchives::empty());
    }
    let id_vec: Vec<String> = unarchive_ids.into_iter().collect();
    let mut budget = CommitBytes::new(store.writer.options.write.max_commit_bytes);
    let snap = store
        .writer
        .write_pool
        .run(async |conn| read(conn, ds.id, None, ReadSet::ids(&id_vec), &mut budget).await)
        .await?;
    if let Some(over) = snap.too_large {
        return Err(over.into());
    }
    let docs = parse_rows(snap.rows)?;
    let now = current_timestamp()?;
    let mut by_action = HashMap::new();

    for (index, action) in actions.iter().enumerate() {
        if matches!(action, ReleaseAction::Unarchive { .. }) {
            let entry = pre_resolve_one(store, ds, index, action, &docs, now, write_grants).await?;
            by_action.insert(index, entry);
        }
    }
    Ok(PreResolvedUnarchives { by_action })
}

async fn pre_resolve_one(
    store: &Store,
    ds: &DatasetHandle,
    index: usize,
    action: &ReleaseAction,
    docs: &HashMap<DocumentId, liberty_mutate::StoredDocument>,
    now: Timestamp,
    write_grants: &WriteGrants,
) -> Result<PreResolvedAction, CommitError> {
    let doc_id = parse_release_id(action)?;
    precheck_unarchive_doc(&doc_id, docs.get(&doc_id), write_grants)?;
    let Some(release_doc) = docs.get(&doc_id) else {
        return Ok(PreResolvedAction {
            release_doc_id: doc_id,
            expected_rev: None,
            extra_ids: Vec::new(),
            restored: Vec::new(),
        });
    };
    let needs_history = preview_unarchive_history(index, action, release_doc, now)?;
    let restored = if needs_history.is_empty() {
        Vec::new()
    } else {
        restore_archived_versions(store, ds, &release_doc.rev, &needs_history).await?
    };
    Ok(PreResolvedAction {
        release_doc_id: doc_id,
        expected_rev: Some(release_doc.rev.clone()),
        extra_ids: needs_history,
        restored,
    })
}

/// Validates that pre-resolved unarchive release docs did not change before
/// the Tier 2a lock was acquired, loads their extra family rows inside `tx`,
/// and returns the per-action restored documents map.
pub(super) async fn apply_pre_resolved_unarchives<'c>(
    executor: impl PgExecutor<'c>,
    ds_id: i32,
    pre: PreResolvedUnarchives,
    loaded: &mut LoadedView,
) -> Result<HashMap<usize, Vec<Value>>, CommitError> {
    if pre.by_action.is_empty() {
        return Ok(HashMap::new());
    }
    let mut restored_map = HashMap::new();
    let mut extra_ids = BTreeSet::new();
    let mut extra_bases = BTreeSet::new();

    for (index, entry) in pre.by_action {
        let current_rev = loaded.docs.get(&entry.release_doc_id).map(|d| &d.rev);
        if current_rev != entry.expected_rev.as_ref() {
            return Err(CommitError::Conflict);
        }
        if entry.extra_ids.is_empty() {
            continue;
        }
        for doc in &entry.restored {
            loaded.body_bytes = loaded.body_bytes.saturating_add(approx_value_bytes(doc));
        }
        collect_extra_targets(&entry.extra_ids, &mut extra_ids, &mut extra_bases);
        restored_map.insert(index, entry.restored);
    }

    if !extra_ids.is_empty() {
        load_extra_family_rows(executor, ds_id, extra_ids, extra_bases, loaded).await?;
    }
    Ok(restored_map)
}

async fn load_extra_family_rows<'c>(
    executor: impl PgExecutor<'c>,
    ds_id: i32,
    extra_ids: BTreeSet<String>,
    extra_bases: BTreeSet<String>,
    loaded: &mut LoadedView,
) -> Result<(), CommitError> {
    let id_vec: Vec<String> = extra_ids.into_iter().collect();
    let base_vec: Vec<String> = extra_bases.into_iter().collect();
    let extra = read(
        executor,
        ds_id,
        None,
        ReadSet {
            ids: &id_vec,
            families: &base_vec,
        },
        &mut loaded.budget,
    )
    .await?;
    if let Some(over) = extra.too_large {
        return Err(over.into());
    }
    loaded.body_bytes = loaded.body_bytes.saturating_add(extra.body_bytes());
    let parsed = parse_rows(extra.rows)?;
    // Uphold invariant H3: commit timestamp is strictly after every read doc's `_updatedAt`.
    for doc in parsed.values() {
        loaded.now = loaded.now.after(doc.updated_at);
    }
    loaded.docs.extend(parsed);
    loaded.members.extend(extra.members);
    Ok(())
}

fn parse_release_id(action: &ReleaseAction) -> Result<DocumentId, StoreError> {
    release_doc_id(action.release_id())
        .parse()
        .map_err(|error| {
            tracing::error!(%error, "release doc id failed validation");
            StoreError::Invariant("release doc id failed validation")
        })
}

fn preview_unarchive_history(
    index: usize,
    action: &ReleaseAction,
    release_doc: &liberty_mutate::StoredDocument,
    now: Timestamp,
) -> Result<Vec<DocumentId>, CommitError> {
    let preview = plan_release(
        action,
        ReleaseView {
            release: Some(release_doc),
            versions: &[],
            published: &[],
        },
        now,
    )
    .map_err(|err| CommitError::Release {
        index,
        kind: Box::new(err),
    })?;
    Ok(preview.needs_history)
}

fn collect_extra_targets(
    needs_history: &[DocumentId],
    extra_ids: &mut BTreeSet<String>,
    extra_bases: &mut BTreeSet<String>,
) {
    for id in needs_history {
        extra_ids.insert(id.to_string());
        extra_bases.insert(id.base().to_owned());
    }
}

fn approx_value_bytes(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(_) => 5,
        Value::Number(_) => 16,
        Value::String(s) => s.len().saturating_add(2),
        Value::Array(items) => items
            .iter()
            .fold(2usize, |acc, v| acc.saturating_add(approx_value_bytes(v))),
        Value::Object(map) => map.iter().fold(2usize, |acc, (k, v)| {
            acc.saturating_add(k.len())
                .saturating_add(approx_value_bytes(v))
                .saturating_add(4)
        }),
    }
}
