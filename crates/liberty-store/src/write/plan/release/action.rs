//! Per-action release planning, limit enforcement, and unarchive restoration
//! mutations.

use std::collections::{BTreeSet, HashMap};

use liberty_core::{DocumentId, ReleaseId, ReleaseLimits, ReleaseState, Timestamp};
use liberty_mutate::{
    Document, Mutation, ReleaseAction, ReleaseError, ReleaseView, ScheduleChange, StoredDocument,
    plan_release,
};
use liberty_value::Value;

use super::overlay::ReleaseOverlay;
use crate::error::StoreError;
use crate::release::release_doc_id;
use crate::write::CommitError;

/// A pending schedule row change produced by `plan_release`; resolved into a
/// [`crate::release::ScheduleOp`] once `plan_transaction` stamps the release
/// document's new `_rev`.
pub(super) enum PendingSchedule {
    Upsert {
        release_id: ReleaseId,
        publish_at: Timestamp,
    },
    Delete {
        release_id: ReleaseId,
    },
}

pub(super) struct PlanAccum {
    pub(super) active_count: u64,
    pub(super) mutations: Vec<Mutation>,
    pub(super) pending_schedules: Vec<PendingSchedule>,
    pub(super) lock_bases: BTreeSet<String>,
}

pub(super) struct ActionPlanState<'a> {
    pub(super) now: Timestamp,
    pub(super) release_limits: ReleaseLimits,
    pub(super) versions_by_release: &'a HashMap<ReleaseId, Vec<StoredDocument>>,
    pub(super) published_by_release: &'a HashMap<ReleaseId, Vec<StoredDocument>>,
    pub(super) restored_by_action: &'a mut HashMap<usize, Vec<Value>>,
}

pub(super) fn plan_one_action(
    index: usize,
    action: &ReleaseAction,
    overlay: &ReleaseOverlay<'_>,
    state: &mut ActionPlanState<'_>,
    accum: &mut PlanAccum,
) -> Result<(), CommitError> {
    let rel_id = action.release_id();
    let doc_id = parse_release_doc_id(index, rel_id)?;
    accum.lock_bases.insert(doc_id.to_string());

    let versions = state
        .versions_by_release
        .get(rel_id)
        .map_or(&[][..], Vec::as_slice);
    if versions.len() > state.release_limits.max_versions_per_release as usize {
        return Err(limit_err(
            index,
            state.release_limits.max_versions_per_release,
        ));
    }
    let published = state
        .published_by_release
        .get(rel_id)
        .map_or(&[][..], Vec::as_slice);
    let release_doc = overlay.get(&doc_id);
    let was_active = release_doc.is_some_and(is_active_or_scheduled);

    let view = ReleaseView {
        release: release_doc,
        versions,
        published,
    };
    let plan = plan_release(action, view, state.now).map_err(|err| CommitError::Release {
        index,
        kind: Box::new(err),
    })?;
    check_active_release_limit(
        index,
        action,
        was_active,
        plan.state,
        &mut accum.active_count,
        state.release_limits,
    )?;
    record_version_bases(versions, &mut accum.lock_bases)?;
    if !plan.needs_history.is_empty() {
        restore_action_history(
            index,
            &plan.needs_history,
            state.restored_by_action,
            state.release_limits,
            accum,
        )?;
    }
    accum.mutations.extend(plan.mutations);
    push_pending_schedule(rel_id, plan.schedule, &mut accum.pending_schedules);
    Ok(())
}

fn restore_action_history(
    index: usize,
    needs_history: &[DocumentId],
    restored_by_action: &mut HashMap<usize, Vec<Value>>,
    release_limits: ReleaseLimits,
    accum: &mut PlanAccum,
) -> Result<(), CommitError> {
    let restored = restored_by_action
        .remove(&index)
        .ok_or(StoreError::Invariant(
            "unarchive action missing restored history documents",
        ))?;
    append_unarchive_restores(index, needs_history, restored, release_limits, accum)
}

fn parse_release_doc_id(index: usize, rel_id: &ReleaseId) -> Result<DocumentId, CommitError> {
    release_doc_id(rel_id)
        .parse()
        .map_err(|err| CommitError::Release {
            index,
            kind: Box::new(ReleaseError::InvalidDocument(
                liberty_mutate::InvalidDocument::InvalidId(err),
            )),
        })
}

fn record_version_bases(
    versions: &[StoredDocument],
    lock_bases: &mut BTreeSet<String>,
) -> Result<(), StoreError> {
    for v in versions {
        let id_str = v
            .body
            .get("_id")
            .and_then(Value::as_str)
            .ok_or(StoreError::Invariant("stored version doc missing `_id`"))?;
        let vid: DocumentId = id_str.parse().map_err(|err| StoreError::InvalidDocument {
            id: id_str.to_owned(),
            reason: format!("stored id: {err}"),
        })?;
        lock_bases.insert(vid.base().to_owned());
    }
    Ok(())
}

fn push_pending_schedule(
    release: &ReleaseId,
    change: ScheduleChange,
    out: &mut Vec<PendingSchedule>,
) {
    match change {
        ScheduleChange::Keep => {}
        ScheduleChange::Set(publish_at) => out.push(PendingSchedule::Upsert {
            release_id: release.clone(),
            publish_at,
        }),
        ScheduleChange::Clear => out.push(PendingSchedule::Delete {
            release_id: release.clone(),
        }),
    }
}

fn check_active_release_limit(
    index: usize,
    action: &ReleaseAction,
    was_active: bool,
    next_state: ReleaseState,
    active_count: &mut u64,
    limits: ReleaseLimits,
) -> Result<(), CommitError> {
    let counts_as_active = !matches!(action, ReleaseAction::Delete { .. })
        && matches!(next_state, ReleaseState::Active | ReleaseState::Scheduled);
    if !was_active && counts_as_active {
        if let Some(limit) = limits.max_releases_per_dataset
            && *active_count >= u64::from(limit)
        {
            return Err(limit_err(index, limit));
        }
        *active_count = active_count.saturating_add(1);
    } else if was_active && !counts_as_active {
        *active_count = active_count.saturating_sub(1);
    }
    Ok(())
}

fn append_unarchive_restores(
    index: usize,
    needs_history: &[DocumentId],
    restored: Vec<Value>,
    limits: ReleaseLimits,
    accum: &mut PlanAccum,
) -> Result<(), CommitError> {
    if needs_history.len() > limits.max_versions_per_release as usize {
        return Err(limit_err(index, limits.max_versions_per_release));
    }
    for body in restored {
        let doc = Document::new(body).map_err(|err| CommitError::Release {
            index,
            kind: Box::new(ReleaseError::InvalidDocument(err)),
        })?;
        accum.lock_bases.insert(doc.id().base().to_owned());
        accum.mutations.push(Mutation::CreateOrReplace(doc));
    }
    Ok(())
}

fn limit_err(index: usize, limit: u32) -> CommitError {
    CommitError::Release {
        index,
        kind: Box::new(ReleaseError::LimitExceeded { limit }),
    }
}

fn is_active_or_scheduled(doc: &StoredDocument) -> bool {
    matches!(
        doc.body.get("state").and_then(Value::as_str),
        Some("active" | "scheduled")
    )
}
