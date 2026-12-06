//! Snapshot loading, [`ReleasePlanTask`] dispatch (inline vs `spawn_blocking`),
//! and shared helpers for release execution.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use liberty_core::{
    Clock as _, DocumentId, ReleaseId, ReleaseLimits, Timestamp, TransactionId, WriteLimits,
};
use liberty_mutate::{ArrayKeys, ReleaseAction, StoredDocument};
use liberty_value::Value;

use crate::clock::SystemClock;
use crate::error::StoreError;
use crate::release::view::{ReleaseReadSpec, load_release_view};
use crate::write::{
    CommitBytes, CommitError, Member, Planned, ReleaseBatch, ReleasePlanInput, WriteGrants,
    group_release_rows, plan_release_commit,
};

pub(super) struct LoadedView {
    pub(super) now: Timestamp,
    pub(super) docs: HashMap<DocumentId, StoredDocument>,
    pub(super) versions: HashMap<ReleaseId, Vec<StoredDocument>>,
    pub(super) published: HashMap<ReleaseId, Vec<StoredDocument>>,
    pub(super) members: Vec<Member>,
    pub(super) active_release_count: u64,
    pub(super) body_bytes: usize,
    pub(super) budget: CommitBytes,
}

/// Typed input to [`run_plan`], replacing a long positional parameter list so
/// both inline and `spawn_blocking` paths construct [`ReleasePlanInput`] once.
pub(super) struct ReleasePlanTask {
    pub(super) write_limits: WriteLimits,
    pub(super) release_limits: ReleaseLimits,
    pub(super) batch: Arc<ReleaseBatch>,
    pub(super) txn: TransactionId,
    pub(super) array_keys: ArrayKeys,
    pub(super) loaded: LoadedView,
    pub(super) restored_by_action: HashMap<usize, Vec<Value>>,
    pub(super) write_grants: WriteGrants,
}

impl ReleasePlanTask {
    fn plan(self) -> Result<Planned, CommitError> {
        plan_release_commit(ReleasePlanInput {
            batch: &self.batch,
            txn: &self.txn,
            now: self.loaded.now,
            docs: self.loaded.docs,
            versions_by_release: self.loaded.versions,
            published_by_release: self.loaded.published,
            restored_by_action: self.restored_by_action,
            members: self.loaded.members,
            active_release_count: self.loaded.active_release_count,
            budget: self.loaded.budget,
            array_keys: self.array_keys,
            write_limits: &self.write_limits,
            release_limits: self.release_limits,
            write_grants: &self.write_grants,
        })
    }
}

pub(super) async fn load_and_group<'c>(
    executor: impl sqlx::PgExecutor<'c>,
    ds: i32,
    txn: &TransactionId,
    batch: &ReleaseBatch,
    limits: ReleaseLimits,
    max_commit_bytes: usize,
    ref_now: Timestamp,
) -> Result<LoadedView, CommitError> {
    let mut budget = CommitBytes::new(max_commit_bytes);
    let spec = ReleaseReadSpec::for_actions(batch.actions(), limits, ref_now);
    let snap = load_release_view(executor, ds, Some(txn.as_str()), &spec, &mut budget).await?;
    if snap.txn_exists {
        return Err(CommitError::TransactionExists);
    }
    if let Some(over) = snap.too_large {
        return Err(over.into());
    }
    let body_bytes = snap.body_bytes();
    let (now, docs, versions, published) = group_release_rows(
        snap.release_rows,
        snap.version_rows,
        snap.published_rows,
        ref_now,
    )?;
    Ok(LoadedView {
        now,
        docs,
        versions,
        published,
        members: snap.members,
        active_release_count: snap.active_release_count,
        body_bytes,
        budget,
    })
}

pub(super) async fn run_plan(task: ReleasePlanTask) -> Result<Planned, CommitError> {
    if task.loaded.body_bytes <= task.write_limits.inline_plan_bytes {
        return task.plan();
    }
    tokio::task::spawn_blocking(move || task.plan())
        .await
        .map_err(StoreError::from)?
}

pub(super) fn exempt_releases(batch: &ReleaseBatch) -> BTreeSet<ReleaseId> {
    batch
        .actions()
        .iter()
        .map(|a| a.release_id().clone())
        .collect()
}

pub(super) fn schedule_clamped_past_wall(
    actions: &[ReleaseAction],
    wall_now: Timestamp,
    clamped_now: Timestamp,
) -> bool {
    actions.iter().any(|a| {
        matches!(
            a,
            ReleaseAction::Schedule { publish_at, .. }
                if *publish_at > wall_now && *publish_at <= clamped_now
        )
    })
}

pub(super) fn current_timestamp() -> Result<Timestamp, StoreError> {
    Ok(SystemClock.timestamp()?)
}
