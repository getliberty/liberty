//! Atomic baseline batch writes and baseline completion for mirror replicas.
//! Baseline documents are written to `public.documents` AND logged in
//! `public.txn_log`/`public.txn_index` grouped by each document's own source
//! `doc.rev.transaction()` as `txn_id` (merging cross-batch when multiple
//! baseline docs share a source revision). Baseline entries are enqueued into
//! `public.txn_pending` and sequenced in `finalize_mirror_baseline_log` /
//! `finish_mirror_baseline`, guaranteeing BOTH `documents.rev == txn_docs.txn_id`
//! AND a creation-from-null baseline entry for `squash_transactions` retention.
//! Human review: Tier 0 -> Tier 1 -> Tier 2 -> Tier 5 lock order and log merging.

pub(super) mod log;

use sqlx::PgConnection;
use time::OffsetDateTime;

use super::MirrorBaselineDoc;
use super::encode::{BaselineTxnGroup, EncodedBaseline, checked_count, encode_baseline};
use super::guard::{AllowedMirrorStates, begin_mirror_tx};
use super::state::require_mirror_updated;
use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::store::Store;

const MIRROR_AUTHOR: &str = "mirror";
const BASELINE_SEQUENCE_BATCH: i32 = 1_000;

impl Store {
    /// Writes one chunk of baseline documents verbatim with their source
    /// revisions into `public.documents`, upserts/merges creation-from-null
    /// `txn_log`/`txn_index` rows keyed by each document's own source
    /// `rev.transaction()`, and increments `mirror_state.documents_synced`.
    pub async fn write_mirror_baseline_batch(
        &self,
        ds: &DatasetHandle,
        docs: Vec<MirrorBaselineDoc>,
    ) -> Result<u64, StoreError> {
        if docs.is_empty() {
            return Ok(0);
        }
        let (count_u64, count) = checked_count(docs.len())?;
        let encoded = tokio::task::spawn_blocking(move || encode_baseline(docs)).await??;
        let (mut tx, _) = begin_mirror_tx(
            &self.pool,
            ds,
            false,
            Some(AllowedMirrorStates::Bootstrapping),
        )
        .await?;
        insert_baseline_docs(&mut tx, ds.id, &encoded).await?;
        for group in &encoded.groups {
            upsert_baseline_txn_group(&mut tx, ds.id, group).await?;
        }
        sqlx::query!(
            "UPDATE public.mirror_state
             SET documents_synced = documents_synced + $2,
                 last_synced_at = now(),
                 updated_at = now()
             WHERE dataset_id = $1",
            ds.id,
            count,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(count_u64)
    }

    /// Enqueues and synchronously sequences all baseline `txn_index` entries
    /// into `txn_seq` + `txn_docs` right after all baseline batches finish and
    /// before live overlap drain begins.
    pub async fn finalize_mirror_baseline_log(&self, ds: &DatasetHandle) -> Result<(), StoreError> {
        self.complete_baseline_log(ds, false).await
    }

    /// Sequences any remaining baseline log rows (idempotent) and marks the
    /// opening baseline complete (`state = 'streaming'`).
    pub async fn finish_mirror_baseline(&self, ds: &DatasetHandle) -> Result<(), StoreError> {
        self.complete_baseline_log(ds, true).await
    }

    async fn complete_baseline_log(
        &self,
        ds: &DatasetHandle,
        mark_streaming: bool,
    ) -> Result<(), StoreError> {
        let (mut tx, _) = begin_mirror_tx(
            &self.pool,
            ds,
            true,
            Some(AllowedMirrorStates::Bootstrapping),
        )
        .await?;
        let _head_seq = sequence_mirror_log(&mut tx, ds.id).await?;
        if mark_streaming {
            let updated = sqlx::query!(
                "UPDATE public.mirror_state
                 SET state = 'streaming', last_error = NULL,
                     last_synced_at = coalesce(last_synced_at, now()),
                     updated_at = now()
                 WHERE dataset_id = $1 AND state = 'bootstrapping'",
                ds.id,
            )
            .execute(&mut *tx)
            .await?
            .rows_affected();
            require_mirror_updated(ds, updated)?;
        }
        tx.commit().await?;
        Ok(())
    }
}

async fn insert_baseline_docs(
    tx: &mut PgConnection,
    ds_id: i32,
    enc: &EncodedBaseline,
) -> Result<(), StoreError> {
    sqlx::query!(
        "INSERT INTO public.documents
           (dataset_id, id, type, rev, created_at, updated_at, body, idx)
         SELECT $1, d.id, d.doc_type, d.rev, d.created_at, d.updated_at, d.body, d.idx::jsonb
         FROM UNNEST($2::text[], $3::text[], $4::text[], $5::timestamptz[],
                     $6::timestamptz[], $7::text[], $8::text[])
              AS d(id, doc_type, rev, created_at, updated_at, body, idx)",
        ds_id,
        &enc.ids,
        &enc.types,
        &enc.revs,
        &enc.created_at,
        &enc.updated_at,
        &enc.bodies,
        &enc.idx,
    )
    .execute(tx)
    .await?;
    Ok(())
}

async fn upsert_baseline_txn_group(
    tx: &mut PgConnection,
    ds_id: i32,
    group: &BaselineTxnGroup,
) -> Result<(), StoreError> {
    let existing = sqlx::query_scalar!(
        "SELECT committed_at FROM public.txn_index
         WHERE dataset_id = $1 AND txn_id = $2 FOR UPDATE",
        ds_id,
        &group.txn_id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    match existing {
        Some(existing_at) => merge_baseline_txn_group(tx, ds_id, existing_at, group).await,
        None => insert_baseline_txn_group(tx, ds_id, group).await,
    }
}

async fn merge_baseline_txn_group(
    tx: &mut PgConnection,
    ds_id: i32,
    existing_at: OffsetDateTime,
    group: &BaselineTxnGroup,
) -> Result<(), StoreError> {
    sqlx::query!(
        "UPDATE public.txn_index
         SET doc_ids = doc_ids || $3, prev_revs = prev_revs || $4
         WHERE dataset_id = $1 AND txn_id = $2",
        ds_id,
        &group.txn_id,
        &group.ids,
        &group.prev_revs,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE public.txn_log
         SET mutations = left(mutations, length(mutations) - 1) || ',' || $4 || ']',
             effects = left(effects, length(effects) - 1) || ',' || $5 || '}'
         WHERE dataset_id = $1 AND txn_id = $2 AND committed_at = $3",
        ds_id,
        &group.txn_id,
        existing_at,
        &group.mutations_inner,
        &group.effects_inner,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn insert_baseline_txn_group(
    tx: &mut PgConnection,
    ds_id: i32,
    group: &BaselineTxnGroup,
) -> Result<(), StoreError> {
    let mutations = format!("[{}]", group.mutations_inner);
    let effects = format!("{{{}}}", group.effects_inner);
    sqlx::query!(
        "WITH stamped AS (SELECT now() AS committed_at),
         logged AS (
           INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
           SELECT $1, $2, committed_at, $3, $4, $5 FROM stamped
         )
         INSERT INTO public.txn_index
           (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
         SELECT $1, $2, committed_at, pg_current_wal_insert_lsn(), $6, $7 FROM stamped",
        ds_id,
        &group.txn_id,
        MIRROR_AUTHOR,
        mutations,
        effects,
        &group.ids,
        &group.prev_revs,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Enqueues any unsequenced `txn_index` rows for `ds_id` into `txn_pending`
/// and runs `liberty_write.sequence` until drained, returning the resulting
/// head sequence number (`hi`). Caller must hold `LockClass::Dataset` +
/// `LockClass::Sequencer` (exclusive).
pub(crate) async fn sequence_mirror_log(
    tx: &mut PgConnection,
    ds_id: i32,
) -> Result<i64, StoreError> {
    sqlx::query!(
        "INSERT INTO public.txn_pending (dataset_id, hint_lsn, txn_id)
         SELECT i.dataset_id, i.hint_lsn, i.txn_id
         FROM public.txn_index i
         WHERE i.dataset_id = $1
           AND NOT EXISTS (
             SELECT 1 FROM public.txn_seq s
             WHERE s.dataset_id = i.dataset_id AND s.txn_id = i.txn_id
           )
           AND NOT EXISTS (
             SELECT 1 FROM public.txn_pending p
             WHERE p.dataset_id = i.dataset_id AND p.txn_id = i.txn_id
           )",
        ds_id,
    )
    .execute(&mut *tx)
    .await?;
    loop {
        let row = sqlx::query!(
            r#"SELECT s.hi AS "hi!", s.stamped AS "stamped!"
               FROM liberty_write.sequence($1, $2) AS s"#,
            ds_id,
            BASELINE_SEQUENCE_BATCH,
        )
        .fetch_one(&mut *tx)
        .await?;
        if row.stamped < i64::from(BASELINE_SEQUENCE_BATCH) {
            return Ok(row.hi);
        }
    }
}
