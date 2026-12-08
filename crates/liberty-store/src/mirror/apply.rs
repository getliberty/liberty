//! Atomic live mirror commits (Tier 0 `live_datasets FOR SHARE` -> Tier 1
//! `Dataset` exclusive -> Tier 5 `mirror_state FOR UPDATE`).
//! Human review: transactions, lock order, cursor rewind, revision gaps.

use sqlx::PgConnection;

use super::baseline::log::{TxnLogEntry, record_txn_log};
use super::encode::{OpPlan, OpWrite, PreparedOp, checked_count, json_quote, plan_one_op};
use super::guard::{AllowedMirrorStates, LockedMirrorState, begin_mirror_tx};
use super::{MirrorApplyOutcome, MirrorOp, MirrorTxnInput};
use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::store::Store;

impl Store {
    /// Applies one complete source transaction group and advances
    /// `mirror_state.last_event_id` atomically in one PostgreSQL transaction.
    pub async fn apply_mirror_transaction(
        &self,
        ds: &DatasetHandle,
        mut input: MirrorTxnInput,
    ) -> Result<MirrorApplyOutcome, StoreError> {
        let (mut tx, locked) =
            begin_mirror_tx(&self.pool, ds, false, Some(AllowedMirrorStates::Active)).await?;
        let locked = locked.ok_or(StoreError::Invariant("active mirror state locked"))?;
        let dup = check_duplicate_txn(&mut tx, ds.id, &input, &locked).await?;
        if dup == DuplicateCheck::AlreadyApplied {
            tx.rollback().await?;
            return Ok(MirrorApplyOutcome::AlreadyApplied);
        }
        let mut ops = std::mem::take(&mut input.ops);
        ops.sort_by(|a, b| {
            a.id()
                .to_string()
                .as_bytes()
                .cmp(b.id().to_string().as_bytes())
        });
        let Some(prepared) = prepare_ops(&mut tx, ds, ops, input.allow_baseline_overlap).await?
        else {
            advance_cursor_only(&mut tx, ds.id, &input, Some(input.txn_id.as_str())).await?;
            tx.commit().await?;
            return Ok(MirrorApplyOutcome::OverlapSkipped);
        };
        if dup == DuplicateCheck::ExistingOverlapOnly {
            return Err(StoreError::MirrorRevisionGap {
                id: input.txn_id.to_string(),
            });
        }
        let written = apply_prepared(&mut tx, ds.id, &input, prepared).await?;
        tx.commit().await?;
        if written > 0 {
            self.writer.sequencer.schedule(ds.id);
        }
        Ok(MirrorApplyOutcome::Applied { documents: written })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DuplicateCheck {
    Fresh,
    AlreadyApplied,
    ExistingOverlapOnly,
}

/// Returns `AlreadyApplied` ONLY for an exact idempotent replay of the latest
/// committed `(txn_id, last_event_id)` pair. Any older or mismatched replay
/// already recorded in `txn_index` fails closed with `MirrorRevisionGap` so
/// cursor rewind and silent skipping are impossible — except during baseline
/// overlap reconciliation where a baseline doc's own source revision already
/// lives in `txn_index` and must verify all ops are `AlreadyReflected`.
async fn check_duplicate_txn(
    tx: &mut PgConnection,
    ds_id: i32,
    input: &MirrorTxnInput,
    locked: &LockedMirrorState,
) -> Result<DuplicateCheck, StoreError> {
    if locked.last_transaction_id.as_deref() == Some(input.txn_id.as_str()) {
        if locked.last_event_id.as_deref() == Some(input.last_event_id.as_str()) {
            return Ok(DuplicateCheck::AlreadyApplied);
        }
        return Err(StoreError::MirrorRevisionGap {
            id: input.txn_id.to_string(),
        });
    }
    if locked.last_event_id.as_deref() == Some(input.last_event_id.as_str()) {
        if input.ops.is_empty() {
            return Ok(DuplicateCheck::AlreadyApplied);
        }
        return Err(StoreError::MirrorRevisionGap {
            id: input.txn_id.to_string(),
        });
    }
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM public.txn_index WHERE dataset_id = $1 AND txn_id = $2
           ) AS "exists!""#,
        ds_id,
        input.txn_id.as_str(),
    )
    .fetch_one(tx)
    .await?;
    if exists {
        if input.allow_baseline_overlap {
            return Ok(DuplicateCheck::ExistingOverlapOnly);
        }
        return Err(StoreError::MirrorRevisionGap {
            id: input.txn_id.to_string(),
        });
    }
    Ok(DuplicateCheck::Fresh)
}

async fn advance_cursor_only(
    tx: &mut PgConnection,
    ds_id: i32,
    input: &MirrorTxnInput,
    record_txn_id: Option<&str>,
) -> Result<(), StoreError> {
    sqlx::query!(
        "UPDATE public.mirror_state
         SET last_event_id = $2,
             last_transaction_id = COALESCE($3, last_transaction_id),
             assets_synced = assets_synced + $4,
             last_synced_at = now(),
             last_error = NULL,
             updated_at = now()
         WHERE dataset_id = $1",
        ds_id,
        input.last_event_id,
        record_txn_id,
        input.assets_synced_delta,
    )
    .execute(tx)
    .await?;
    Ok(())
}

async fn prepare_ops(
    tx: &mut PgConnection,
    ds: &DatasetHandle,
    ops: Vec<MirrorOp>,
    allow_overlap: bool,
) -> Result<Option<Vec<PreparedOp>>, StoreError> {
    let mut prepared = Vec::with_capacity(ops.len());
    let mut reflected = 0usize;
    let mut first_id: Option<String> = None;
    for op in ops {
        let id_str = op.id().to_string();
        if first_id.is_none() {
            first_id = Some(id_str.clone());
        }
        let current = sqlx::query!(
            "SELECT rev, body FROM public.documents WHERE dataset_id = $1 AND id = $2",
            ds.id,
            id_str,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let existing = current.map(|r| (r.rev, r.body));
        match plan_one_op(op, existing, allow_overlap)? {
            OpPlan::AlreadyReflected => reflected += 1,
            OpPlan::Apply(item) => prepared.push(*item),
        }
    }
    if reflected == 0 {
        return Ok(Some(prepared));
    }
    if prepared.is_empty() {
        return Ok(None);
    }
    Err(StoreError::MirrorRevisionGap {
        id: first_id.unwrap_or_default(),
    })
}

async fn apply_prepared(
    tx: &mut PgConnection,
    ds_id: i32,
    input: &MirrorTxnInput,
    prepared: Vec<PreparedOp>,
) -> Result<u64, StoreError> {
    if prepared.is_empty() {
        advance_cursor_only(tx, ds_id, input, None).await?;
        return Ok(0);
    }
    let (written_u64, written) = checked_count(prepared.len())?;
    let mut ids = Vec::with_capacity(prepared.len());
    let mut prev_revs = Vec::with_capacity(prepared.len());
    let mut mutations = String::from("[");
    let mut effects = String::from("{");
    for (idx, item) in prepared.into_iter().enumerate() {
        if idx > 0 {
            mutations.push(',');
            effects.push(',');
        }
        mutations.push_str(&item.mutation_json);
        let key = json_quote(&item.id)?;
        effects.push_str(&key);
        effects.push(':');
        effects.push_str(&item.effect_json);
        apply_one_write(tx, ds_id, &item.id, item.write).await?;
        ids.push(item.id);
        prev_revs.push(item.prev_rev);
    }
    mutations.push(']');
    effects.push('}');
    record_txn_log(
        tx,
        TxnLogEntry {
            ds_id,
            txn_id: &input.txn_id,
            at: input.committed_at.to_offset_date_time(),
            ids: &ids,
            prev_revs: &prev_revs,
            mutations: &mutations,
            effects: &effects,
        },
    )
    .await?;
    update_checkpoint(tx, ds_id, input, written).await?;
    Ok(written_u64)
}

async fn update_checkpoint(
    tx: &mut PgConnection,
    ds_id: i32,
    input: &MirrorTxnInput,
    written: i64,
) -> Result<(), StoreError> {
    sqlx::query!(
        "UPDATE public.mirror_state
         SET last_event_id = $2, last_transaction_id = $3,
             documents_synced = documents_synced + $4,
             transactions_synced = transactions_synced + 1,
             assets_synced = assets_synced + $5,
             last_synced_at = now(), last_error = NULL, updated_at = now()
         WHERE dataset_id = $1",
        ds_id,
        input.last_event_id,
        input.txn_id.as_str(),
        written,
        input.assets_synced_delta,
    )
    .execute(tx)
    .await?;
    Ok(())
}

async fn apply_one_write(
    tx: &mut PgConnection,
    ds_id: i32,
    id: &str,
    write: OpWrite,
) -> Result<(), StoreError> {
    match write {
        OpWrite::Upsert {
            doc_type,
            rev,
            created_at,
            updated_at,
            body,
            idx,
        } => {
            sqlx::query!(
                "INSERT INTO public.documents
                   (dataset_id, id, type, rev, created_at, updated_at, body, idx)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8::text::jsonb)
                 ON CONFLICT (dataset_id, id) DO UPDATE SET
                   type = excluded.type, rev = excluded.rev,
                   updated_at = excluded.updated_at, body = excluded.body, idx = excluded.idx",
                ds_id,
                id,
                doc_type,
                rev,
                created_at,
                updated_at,
                body,
                idx,
            )
            .execute(tx)
            .await?;
        }
        OpWrite::Delete { expected_rev } => {
            let deleted = sqlx::query!(
                "DELETE FROM public.documents WHERE dataset_id = $1 AND id = $2 AND rev = $3",
                ds_id,
                id,
                expected_rev,
            )
            .execute(tx)
            .await?
            .rows_affected();
            if deleted == 0 {
                return Err(StoreError::MirrorRevisionGap { id: id.to_owned() });
            }
        }
    }
    Ok(())
}
