//! One planning pass: the read rows parsed, the clock read and clamped,
//! the writes planned (mutations by `liberty_mutate::plan_transaction`,
//! actions expanded first, `actions`) and the plan encoded.

use liberty_core::{Clock as _, DocumentId, TransactionId, WriteLimits};
use liberty_mutate::{
    ArrayKeys, Mutation, Semantics, Target, TxnContext, TxnError, TxnPlan, plan_transaction,
};

use crate::clock::SystemClock;
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::write::commit::{Member, StoredRow, parse_rows};
use crate::write::plan::actions::plan_actions;
use crate::write::plan::encode::{CommitArgs, FamilyGuard, encode};
use crate::write::plan::executed::executed;
use crate::write::plan::ids::RandomIds;
use crate::write::plan::release::plan_release_batch;
use crate::write::plan::select::SelectFault;
use crate::write::plan::source::{CommitSource, DocumentReads, Selections};
use crate::write::plan::variant::plan_variant_batch;
use crate::write::{
    CommitBody, CommitBytes, CommitError, MutationBatch, WriteGrants, locate_denied_purge,
    precheck_commit,
};

/// One planning pass's inputs.
pub(crate) struct PlanInput<'a> {
    pub(crate) body: &'a CommitBody,
    /// The base ids of the families an actions request locks (empty for
    /// mutations).
    pub(crate) families: &'a [String],
    pub(crate) txn: &'a TransactionId,
    /// The named documents that exist.
    pub(crate) rows: Vec<StoredRow>,
    /// Every member of `families`, by id and `_rev`.
    pub(crate) members: Vec<Member>,
    /// The byte budget, after the read step's rows.
    pub(crate) budget: CommitBytes,
    pub(crate) array_keys: ArrayKeys,
    pub(crate) limits: &'a WriteLimits,
    pub(crate) write_grants: &'a WriteGrants,
    pub(crate) selection_access: &'a ReadAccess,
}

/// A planned and encoded transaction.
pub(crate) struct Planned {
    pub(crate) plan: TxnPlan<'static>,
    pub(crate) args: CommitArgs,
}

/// Plans `input` and encodes it: O(read bytes + patch work + written
/// bytes). The clock is read here, then clamped past every document read
/// (H3), so every write of the transaction carries one `_updatedAt`.
pub(crate) fn plan(
    input: PlanInput<'_>,
    selections: Option<Selections>,
) -> Result<Planned, CommitError> {
    let members = member_ids(&input.members)?;
    let families = family_guard(input.families, input.members);
    let docs = parse_rows(input.rows)?;
    precheck_commit(
        input.body,
        &docs,
        input.write_grants,
        input.selection_access,
    )
    .map_err(|denied| locate_denied_purge(input.body, denied))?;
    let now = SystemClock.timestamp().map_err(StoreError::from)?;
    let now = docs
        .values()
        .fold(now, |now, doc| now.after(doc.updated_at));
    let reads = match input.body {
        CommitBody::Mutations(_) => DocumentReads::Once,
        CommitBody::Actions(_) | CommitBody::Release(_) | CommitBody::Variant(_) => {
            DocumentReads::Twice
        }
    };
    let mut source = CommitSource::new(docs, members, reads, selections, input.budget);
    let mut ids = RandomIds;
    let mut context = TxnContext {
        transaction: input.txn,
        now,
        semantics: Semantics::ContentLake,
        array_keys: input.array_keys,
        max_selected: input.limits.max_delete_by_query,
        ids: &mut ids,
    };
    let (plan, logged) = match input.body {
        CommitBody::Mutations(batch) => plan_mutations(batch, &mut source, &mut context)?,
        CommitBody::Actions(batch) => plan_actions(batch, &mut source, &mut context)?,
        CommitBody::Release(batch) => plan_release_batch(batch)?,
        CommitBody::Variant(batch) => plan_variant_batch(batch, &mut source, &mut context)?,
    };
    let args = encode(&plan, logged, families)?;
    source.budget.charge(args.written_bytes())?;
    Ok(Planned { plan, args })
}

/// The guard of `families`: every member read, with its `_rev`.
/// O(members).
fn family_guard(families: &[String], members: Vec<Member>) -> FamilyGuard {
    let (ids, revs) = members.into_iter().map(|m| (m.id, m.rev)).unzip();
    FamilyGuard {
        bases: families.to_vec(),
        ids,
        revs,
    }
}

/// The members' ids, parsed: what a delete lists. O(members).
pub(super) fn member_ids(members: &[Member]) -> Result<Vec<DocumentId>, StoreError> {
    members.iter().map(member_id).collect()
}

/// A member's stored id, parsed; an id that does not parse is an invalid
/// stored document, never skipped.
pub(super) fn member_id(member: &Member) -> Result<DocumentId, StoreError> {
    member
        .id
        .parse()
        .map_err(|error| StoreError::InvalidDocument {
            id: member.id.clone(),
            reason: format!("stored id: {error}"),
        })
}

/// Plans `batch`; logs its mutations as executed (`executed`).
fn plan_mutations(
    batch: &MutationBatch,
    source: &mut CommitSource,
    context: &mut TxnContext<'_>,
) -> Result<(TxnPlan<'static>, String), CommitError> {
    let plan = plan_transaction(batch.mutations(), source, context)
        .map_err(|error| planning_failed(error, batch.mutations()))?;
    let logged = executed(batch.wire(), plan.results()).to_json_string();
    Ok((plan.into_owned(), logged))
}

fn planning_failed(error: TxnError<SelectFault>, mutations: &[Mutation]) -> CommitError {
    match error {
        TxnError::Mutation(error) => CommitError::Mutation(error),
        TxnError::Source {
            index,
            error: SelectFault::Query(error),
        } => {
            let Some(query) = selection_query(mutations.get(index)) else {
                tracing::error!(index, %error, "a selection failed for a mutation that selects nothing");
                return StoreError::Invariant("only a mutation with a query target selects").into();
            };
            CommitError::Selection {
                index,
                query: query.to_owned(),
                error: Box::new(error),
            }
        }
        TxnError::Source { error, .. } => error.into_commit_error(),
    }
}

/// The query `mutation` selects its documents with; `None` for one that
/// names its document or creates one (no such mutation runs a selection).
fn selection_query(mutation: Option<&Mutation>) -> Option<&str> {
    let target = match mutation? {
        Mutation::Delete(delete) => &delete.target,
        Mutation::Patch(patch) => patch.target(),
        Mutation::Create(_) | Mutation::CreateOrReplace(_) | Mutation::CreateIfNotExists(_) => {
            return None;
        }
    };
    match target {
        Target::Query { query, .. } => Some(query),
        Target::Id(_) => None,
    }
}
