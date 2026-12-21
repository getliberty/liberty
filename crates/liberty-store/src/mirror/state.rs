//! Mirror state queries, bootstrap/rebaseline initialization, and lifecycle updates.
//! Human review: transactions, locking order (`live_datasets FOR SHARE` -> `Dataset`
//! -> `Sequencer`), and replica lock.

use sqlx::PgConnection;

use super::checkpoint::{RawMirrorRow, decode_row};
use super::guard::{AllowedMirrorStates, begin_mirror_tx};
use super::{MirrorConfigRow, MirrorStateRow, MirrorStatus};
use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::store::Store;

enum BootstrapMode {
    Fresh { rebaseline: bool },
    ExistingActive,
}

impl Store {
    /// Returns the active mirror state for `ds`, if any.
    pub async fn mirror_state(
        &self,
        ds: &DatasetHandle,
    ) -> Result<Option<MirrorStateRow>, StoreError> {
        let row = sqlx::query_as!(
            RawMirrorRow,
            r#"SELECT m.dataset_id, m.source_url, m.source_dataset, m.api_version, m.state,
                      m.last_event_id, m.last_transaction_id, m.documents_synced,
                      m.transactions_synced, m.assets_synced, m.last_synced_at, m.last_error,
                      m.created_at, m.updated_at
               FROM public.mirror_state m
               JOIN public.live_datasets d ON d.dataset_id = m.dataset_id
               WHERE m.dataset_id = $1"#,
            ds.id,
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(decode_row).transpose()
    }

    /// Whether `ds` is currently an active read-only mirror replica.
    pub async fn is_mirrored(&self, ds: &DatasetHandle) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (
                 SELECT 1 FROM public.mirror_state m
                 JOIN public.live_datasets d ON d.dataset_id = m.dataset_id
                 WHERE m.dataset_id = $1
               ) AS "mirrored!""#,
            ds.id,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Begins a fresh baseline bootstrap on `ds` under Tier 0 (`live_datasets
    /// FOR SHARE`) -> Tier 1 (`Dataset` exclusive) -> Tier 2 (`Sequencer`
    /// exclusive). When `rebaseline` is true, wipes existing dataset content
    /// and metadata; when false, refuses non-empty datasets (`MirrorTargetNotEmpty`).
    /// Resets `mirror_state.created_at = now()` on every fresh incarnation.
    pub async fn start_mirror_bootstrap(
        &self,
        ds: &DatasetHandle,
        config: &MirrorConfigRow,
        rebaseline: bool,
    ) -> Result<MirrorStateRow, StoreError> {
        self.start_bootstrap_inner(ds, config, BootstrapMode::Fresh { rebaseline })
            .await
    }

    /// Re-bootstraps an existing active (`streaming` or `paused`) quiet-baseline
    /// replica. Locks `mirror_state FOR UPDATE` and verifies `state IN
    /// ('streaming', 'paused')` BEFORE wiping dataset content, failing closed
    /// with `MirrorNotActive` if the replica was promoted or failed.
    pub async fn start_mirror_rebootstrap(
        &self,
        ds: &DatasetHandle,
        config: &MirrorConfigRow,
    ) -> Result<MirrorStateRow, StoreError> {
        self.start_bootstrap_inner(ds, config, BootstrapMode::ExistingActive)
            .await
    }

    async fn start_bootstrap_inner(
        &self,
        ds: &DatasetHandle,
        config: &MirrorConfigRow,
        mode: BootstrapMode,
    ) -> Result<MirrorStateRow, StoreError> {
        let allowed = match mode {
            BootstrapMode::Fresh { .. } => None,
            BootstrapMode::ExistingActive => Some(AllowedMirrorStates::LiveOrPaused),
        };
        let (mut tx, _) = begin_mirror_tx(&self.pool, ds, true, allowed).await?;
        match mode {
            BootstrapMode::Fresh { rebaseline: false } => ensure_empty_dataset(&mut tx, ds).await?,
            BootstrapMode::Fresh { rebaseline: true } | BootstrapMode::ExistingActive => {
                wipe_dataset_content(&mut tx, ds.id).await?;
            }
        }
        let row = sqlx::query_as!(
            RawMirrorRow,
            r#"INSERT INTO public.mirror_state (
                 dataset_id, source_url, source_dataset, api_version, state,
                 last_event_id, last_transaction_id, documents_synced,
                 transactions_synced, assets_synced, last_synced_at, last_error,
                 created_at, updated_at
               )
               VALUES ($1, $2, $3, $4, 'bootstrapping', NULL, NULL, 0, 0, 0, NULL, NULL, now(), now())
               ON CONFLICT (dataset_id) DO UPDATE SET
                 source_url = excluded.source_url,
                 source_dataset = excluded.source_dataset,
                 api_version = excluded.api_version,
                 state = 'bootstrapping',
                 last_event_id = NULL,
                 last_transaction_id = NULL,
                 documents_synced = 0,
                 transactions_synced = 0,
                 assets_synced = 0,
                 last_synced_at = NULL,
                 last_error = NULL,
                 created_at = now(),
                 updated_at = now()
               RETURNING dataset_id, source_url, source_dataset, api_version, state,
                         last_event_id, last_transaction_id, documents_synced,
                         transactions_synced, assets_synced, last_synced_at, last_error,
                         created_at, updated_at"#,
            ds.id,
            config.source_url,
            config.source_dataset,
            config.api_version,
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        decode_row(row)
    }

    /// Updates `mirror_state.state` and its redacted `last_error` category
    /// under Tier 0 (`live_datasets FOR SHARE`) -> Tier 1 (`Dataset` exclusive)
    /// -> Tier 5 (`mirror_state FOR UPDATE`) so status updates serialize
    /// atomically against `promote_mirror` and `fork_dataset`.
    /// Transitions to `'paused'` or `'streaming'` apply only to `'streaming'`
    /// or `'paused'` rows — never overwriting `'failed'` or `'bootstrapping'`
    /// (only `finish_mirror_baseline` transitions `'bootstrapping' -> 'streaming'`).
    /// Transitioning to `'bootstrapping'` via this method is refused.
    pub async fn set_mirror_status(
        &self,
        ds: &DatasetHandle,
        state: MirrorStatus,
        last_error: Option<&str>,
    ) -> Result<(), StoreError> {
        let allowed = match state {
            MirrorStatus::Paused | MirrorStatus::Streaming => AllowedMirrorStates::LiveOrPaused,
            MirrorStatus::Failed => AllowedMirrorStates::Any,
            MirrorStatus::Bootstrapping => {
                return Err(StoreError::MirrorNotActive(ds.scope.clone()));
            }
        };
        let (mut tx, _) = begin_mirror_tx(&self.pool, ds, false, Some(allowed)).await?;
        let updated = sqlx::query!(
            "UPDATE public.mirror_state
             SET state = $2, last_error = $3, updated_at = now()
             WHERE dataset_id = $1",
            ds.id,
            state.as_str(),
            last_error,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        require_mirror_updated(ds, updated)?;
        tx.commit().await?;
        Ok(())
    }

    /// Increments `mirror_state.assets_synced` after verifying and storing
    /// baseline asset binaries, serialized under Tier 0 -> Tier 1 -> Tier 5
    /// while the mirror is active (`bootstrapping` or `streaming`).
    pub async fn record_mirror_assets_synced(
        &self,
        ds: &DatasetHandle,
        delta: i64,
    ) -> Result<(), StoreError> {
        if delta <= 0 {
            return Ok(());
        }
        let (mut tx, _) =
            begin_mirror_tx(&self.pool, ds, false, Some(AllowedMirrorStates::Active)).await?;
        let updated = sqlx::query!(
            "UPDATE public.mirror_state
             SET assets_synced = assets_synced + $2,
                 last_synced_at = now(),
                 updated_at = now()
             WHERE dataset_id = $1",
            ds.id,
            delta,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        require_mirror_updated(ds, updated)?;
        tx.commit().await?;
        Ok(())
    }
}

pub(super) fn require_mirror_updated(ds: &DatasetHandle, rows: u64) -> Result<(), StoreError> {
    if rows == 0 {
        return Err(StoreError::MirrorNotActive(ds.scope.clone()));
    }
    Ok(())
}

async fn ensure_empty_dataset(tx: &mut PgConnection, ds: &DatasetHandle) -> Result<(), StoreError> {
    let has_content = sqlx::query_scalar!(
        r#"SELECT (
             EXISTS (SELECT 1 FROM public.documents WHERE dataset_id = $1)
             OR EXISTS (SELECT 1 FROM public.txn_index WHERE dataset_id = $1)
             OR EXISTS (SELECT 1 FROM public.txn_pending WHERE dataset_id = $1)
             OR EXISTS (SELECT 1 FROM public.txn_seq WHERE dataset_id = $1)
             OR EXISTS (SELECT 1 FROM public.txn_docs WHERE dataset_id = $1)
             OR EXISTS (SELECT 1 FROM public.txn_log WHERE dataset_id = $1)
             OR EXISTS (SELECT 1 FROM public.history_snapshots WHERE dataset_id = $1)
             OR EXISTS (SELECT 1 FROM public.history_retention WHERE dataset_id = $1)
             OR EXISTS (SELECT 1 FROM public.release_schedules WHERE dataset_id = $1)
             OR EXISTS (SELECT 1 FROM public.import_jobs WHERE dataset_id = $1)
           ) AS "exists!""#,
        ds.id,
    )
    .fetch_one(tx)
    .await?;
    if has_content {
        return Err(StoreError::MirrorTargetNotEmpty(ds.scope.clone()));
    }
    Ok(())
}

/// Deletes everything `ds_id` holds. Its log goes on after the old one, one
/// position left out: whoever stood anywhere in the old log (a listener's
/// tailer in another process, caught up or not) finds a stretch pruned by
/// retention next and starts over, where positions given out twice would
/// look like nothing new. History starts at the wipe.
/// Callers hold the dataset and sequencer locks exclusively.
async fn wipe_dataset_content(tx: &mut PgConnection, ds_id: i32) -> Result<(), StoreError> {
    sqlx::query!(
        "WITH d1 AS (DELETE FROM public.release_schedules WHERE dataset_id = $1),
              d2 AS (DELETE FROM public.webhook_cursors WHERE dataset_id = $1),
              d3 AS (DELETE FROM public.import_jobs WHERE dataset_id = $1),
              d4 AS (DELETE FROM public.history_snapshots WHERE dataset_id = $1),
              d5 AS (
                INSERT INTO public.history_retention AS r
                  (dataset_id, pruned_through_seq, pruned_before, snapshot_scanned_seq)
                SELECT $1, old.head + 1, clock_timestamp(), old.head + 1
                  FROM (SELECT GREATEST(
                          (SELECT max(seq) FROM public.txn_seq WHERE dataset_id = $1),
                          (SELECT pruned_through_seq FROM public.history_retention
                            WHERE dataset_id = $1),
                          0) AS head) old
                ON CONFLICT (dataset_id) DO UPDATE SET
                  pruned_through_seq = excluded.pruned_through_seq,
                  pruned_before = GREATEST(r.pruned_before, excluded.pruned_before),
                  snapshot_scanned_seq = excluded.snapshot_scanned_seq),
              d6 AS (DELETE FROM public.sequencer_pending_flush WHERE dataset_id = $1),
              d7 AS (DELETE FROM public.txn_docs WHERE dataset_id = $1),
              d8 AS (DELETE FROM public.txn_seq WHERE dataset_id = $1),
              d9 AS (DELETE FROM public.txn_pending WHERE dataset_id = $1),
              d10 AS (DELETE FROM public.txn_log WHERE dataset_id = $1),
              d11 AS (DELETE FROM public.txn_index WHERE dataset_id = $1)
         DELETE FROM public.documents WHERE dataset_id = $1",
        ds_id,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}
