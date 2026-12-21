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

use std::collections::HashMap;

use sqlx::PgConnection;
use time::OffsetDateTime;

use super::MirrorBaselineDoc;
use super::encode::{BaselineTxnGroup, checked_count, encode_baseline};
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
        if let Some(id) = encoded.rows.write(&mut tx, ds.id).await?.first() {
            let reason = "the baseline holds it twice";
            return Err(StoreError::invalid_document(id, reason));
        }
        log_baseline_groups(&mut tx, ds.id, encoded.groups).await?;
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

/// Logs a batch's transactions: a revision first seen here gets its rows,
/// all new ones in one statement; one an earlier batch logged (its
/// documents span batches) is extended.
async fn log_baseline_groups(
    tx: &mut PgConnection,
    ds_id: i32,
    groups: Vec<BaselineTxnGroup>,
) -> Result<(), StoreError> {
    let txn_ids: Vec<String> = groups.iter().map(|g| g.txn_id.clone()).collect();
    let logged = sqlx::query!(
        "SELECT txn_id, committed_at FROM public.txn_index
         WHERE dataset_id = $1 AND txn_id = ANY($2) FOR UPDATE",
        ds_id,
        &txn_ids,
    )
    .fetch_all(&mut *tx)
    .await?;
    let logged: HashMap<String, OffsetDateTime> = logged
        .into_iter()
        .map(|row| (row.txn_id, row.committed_at))
        .collect();
    let mut new = Vec::with_capacity(groups.len());
    for group in groups {
        match logged.get(&group.txn_id) {
            Some(&at) => merge_baseline_txn_group(tx, ds_id, at, &group).await?,
            None => new.push(group),
        }
    }
    if new.is_empty() {
        return Ok(());
    }
    insert_baseline_txn_groups(tx, ds_id, new).await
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

async fn insert_baseline_txn_groups(
    tx: &mut PgConnection,
    ds_id: i32,
    groups: Vec<BaselineTxnGroup>,
) -> Result<(), StoreError> {
    let n = groups.len();
    let (mut txn_ids, mut mutations, mut effects) = (
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    );
    // Each document beside its transaction: SQL has no ragged arrays.
    let (mut doc_txns, mut doc_ids) = (Vec::with_capacity(n), Vec::with_capacity(n));
    let mut prev_revs = Vec::with_capacity(n);
    for group in groups {
        doc_txns.extend(std::iter::repeat_n(group.txn_id.clone(), group.ids.len()));
        doc_ids.extend(group.ids);
        prev_revs.extend(group.prev_revs);
        txn_ids.push(group.txn_id);
        mutations.push(format!("[{}]", group.mutations_inner));
        effects.push(format!("{{{}}}", group.effects_inner));
    }
    sqlx::query!(
        "WITH logged AS (
           INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
           SELECT $1, t.txn_id, now(), $2, t.mutations, t.effects
           FROM UNNEST($3::text[], $4::text[], $5::text[]) AS t(txn_id, mutations, effects)
         )
         INSERT INTO public.txn_index
           (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
         SELECT $1, d.txn_id, now(), pg_current_wal_insert_lsn(),
                array_agg(d.id ORDER BY d.ord), array_agg(d.prev_rev ORDER BY d.ord)
         FROM UNNEST($6::text[], $7::text[], $8::text[])
              WITH ORDINALITY AS d(txn_id, id, prev_rev, ord)
         GROUP BY d.txn_id",
        ds_id,
        MIRROR_AUTHOR,
        &txn_ids,
        &mutations,
        &effects,
        &doc_txns,
        &doc_ids,
        &prev_revs,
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
