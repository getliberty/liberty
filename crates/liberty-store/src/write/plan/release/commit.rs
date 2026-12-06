//! Orchestrates `plan_release_commit`: runs per-action planning, executes
//! `plan_transaction`, derives `ScheduleOp`s directly from each written release
//! document's new `_rev`, and encodes `CommitArgs`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use liberty_core::{
    DocumentId, ReleaseId, ReleaseLimits, Rev, Timestamp, TransactionId, WriteLimits,
};
use liberty_mutate::{ArrayKeys, Semantics, StoredDocument, TxnContext, TxnPlan, plan_transaction};
use liberty_value::Value;

use super::action::{ActionPlanState, PendingSchedule, PlanAccum, plan_one_action};
use super::overlay::{OverlayCtx, ReleaseOverlay};
use super::rows::{build_family_guard, map_plan_error};
use crate::error::StoreError;
use crate::release::{ScheduleOp, release_doc_id};
use crate::write::commit::Member;
use crate::write::plan::encode::encode;
use crate::write::plan::executed::serialize_logged_mutations;
use crate::write::plan::ids::RandomIds;
use crate::write::plan::planner::{Planned, member_ids};
use crate::write::plan::source::{CommitSource, DocumentReads};
use crate::write::{CommitBytes, CommitError, ReleaseBatch, WriteGrants, precheck_release};

/// Inputs to [`plan_release_commit`], prepared from one consistent snapshot.
pub(crate) struct ReleasePlanInput<'a> {
    pub(crate) batch: &'a ReleaseBatch,
    pub(crate) txn: &'a TransactionId,
    pub(crate) now: Timestamp,
    pub(crate) docs: HashMap<DocumentId, StoredDocument>,
    pub(crate) versions_by_release: HashMap<ReleaseId, Vec<StoredDocument>>,
    pub(crate) published_by_release: HashMap<ReleaseId, Vec<StoredDocument>>,
    pub(crate) restored_by_action: HashMap<usize, Vec<Value>>,
    pub(crate) members: Vec<Member>,
    pub(crate) active_release_count: u64,
    pub(crate) budget: CommitBytes,
    pub(crate) array_keys: ArrayKeys,
    pub(crate) write_limits: &'a WriteLimits,
    pub(crate) release_limits: ReleaseLimits,
    pub(crate) write_grants: &'a WriteGrants,
}

/// Placeholder kept for `planner::plan`; releases enter [`plan_release_commit`].
pub(in crate::write::plan) fn plan_release_batch(
    _batch: &ReleaseBatch,
) -> Result<(TxnPlan<'static>, String), CommitError> {
    Err(StoreError::Invariant("release commits plan through plan_release_commit").into())
}

/// Plans `input` into a single [`Planned`] commit covering all version/published
/// mutations, the release document write(s), full `FamilyGuard` locks, and
/// atomic `ScheduleOp`s whose `release_rev` is read directly from the planned
/// release document's stamped `_rev`.
pub(crate) fn plan_release_commit(mut input: ReleasePlanInput<'_>) -> Result<Planned, CommitError> {
    precheck_release(input.batch, &input.docs, input.write_grants)?;
    let mut accum = plan_all_actions(&mut input)?;

    let member_ids = member_ids(&input.members)?;
    let mut source = CommitSource::new(
        input.docs,
        member_ids,
        DocumentReads::Twice,
        None,
        input.budget,
    );
    let mut ids = RandomIds;
    let mut context = TxnContext {
        transaction: input.txn,
        now: input.now,
        semantics: Semantics::ContentLake,
        array_keys: input.array_keys,
        max_selected: input.write_limits.max_delete_by_query,
        ids: &mut ids,
    };
    let txn_plan = plan_transaction(&accum.mutations, &mut source, &mut context)
        .map_err(map_plan_error)?
        .into_owned();
    for write in txn_plan.writes() {
        accum.lock_bases.insert(write.id.base().to_owned());
    }

    let schedule_ops = resolve_schedule_ops(accum.pending_schedules, &txn_plan)?;
    let logged = serialize_logged_mutations(&accum.mutations)?;
    let families = build_family_guard(accum.lock_bases, input.members)?;
    let mut args = encode(&txn_plan, logged, families)?;
    args.schedule_ops = schedule_ops;
    source.budget.charge(args.written_bytes())?;
    Ok(Planned {
        plan: txn_plan,
        args,
    })
}

fn plan_all_actions(input: &mut ReleasePlanInput<'_>) -> Result<PlanAccum, CommitError> {
    let mut accum = PlanAccum {
        active_count: input.active_release_count,
        mutations: Vec::new(),
        pending_schedules: Vec::new(),
        lock_bases: BTreeSet::new(),
    };
    let actions = input.batch.actions();
    let mut overlay = ReleaseOverlay::new(&input.docs);
    let overlay_ctx = OverlayCtx {
        txn: input.txn,
        now: input.now,
        array_keys: input.array_keys,
        max_selected: input.write_limits.max_delete_by_query,
    };
    for (index, action) in actions.iter().enumerate() {
        let mut_start = accum.mutations.len();
        let mut state = ActionPlanState {
            now: input.now,
            release_limits: input.release_limits,
            versions_by_release: &input.versions_by_release,
            published_by_release: &input.published_by_release,
            restored_by_action: &mut input.restored_by_action,
        };
        plan_one_action(index, action, &overlay, &mut state, &mut accum)?;
        if index + 1 < actions.len() {
            overlay.apply_action_mutations(
                &accum.mutations[mut_start..],
                overlay_ctx,
                &mut input.versions_by_release,
                &mut input.published_by_release,
            )?;
        }
    }
    Ok(accum)
}

/// Resolves each [`PendingSchedule`] into a [`ScheduleOp`], collapsing
/// multiple changes for the same `ReleaseId` (last op wins, e.g.
/// `[Schedule(r1), Unschedule(r1)]` → `Delete(r1)`) and extracting
/// `release_rev` directly from the written `_.releases.<id>` document's new
/// `_rev` in `txn_plan`.
fn resolve_schedule_ops(
    pending: Vec<PendingSchedule>,
    txn_plan: &TxnPlan<'_>,
) -> Result<Vec<ScheduleOp>, StoreError> {
    let mut collapsed: BTreeMap<ReleaseId, PendingSchedule> = BTreeMap::new();
    for op in pending {
        let key = match &op {
            PendingSchedule::Upsert { release_id, .. } | PendingSchedule::Delete { release_id } => {
                release_id.clone()
            }
        };
        collapsed.insert(key, op);
    }
    let mut out = Vec::with_capacity(collapsed.len());
    for (_, op) in collapsed {
        match op {
            PendingSchedule::Upsert {
                release_id,
                publish_at,
            } => {
                let doc_id: DocumentId = release_doc_id(&release_id).parse().map_err(|error| {
                    tracing::error!(%error, "release doc id failed validation");
                    StoreError::Invariant("release doc id failed validation")
                })?;
                let rev_str = txn_plan
                    .writes()
                    .find(|w| w.id == &doc_id)
                    .and_then(|w| w.after)
                    .and_then(|body| body.get("_rev"))
                    .and_then(Value::as_str)
                    .ok_or(StoreError::Invariant(
                        "scheduled release upsert is missing written release document _rev",
                    ))?;
                let release_rev: Rev = rev_str.parse().map_err(|error| {
                    tracing::error!(%error, "written release document _rev failed validation");
                    StoreError::Invariant("written release document _rev failed validation")
                })?;
                out.push(ScheduleOp::Upsert {
                    release_id,
                    publish_at,
                    release_rev,
                });
            }
            PendingSchedule::Delete { release_id } => {
                out.push(ScheduleOp::Delete { release_id });
            }
        }
    }
    Ok(out)
}
