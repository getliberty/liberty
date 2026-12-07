//! Per-dataset history retention pass (human review: retention deletes and
//! lock order).
//!
//! Acquires locks in the global order (`crate::locks`): `dataset_lock_class` (shared, verifying
//! the dataset is in `public.live_datasets`), then `seq_lock_class`
//! (exclusive, matching `purge_dataset_rows` and serialising against
//! `liberty_write.sequence`), reads up to `RETENTION_BATCH` contiguous
//! expired transactions plus any touched prior squashed rows, squashes via
//! [`crate::history::squash_transactions`], and commits the replacement in one
//! transaction (`write::apply_prune`).
//!
//! Complexity per bounded pass: `O(RETENTION_BATCH + |touched docs| log W +
//! sum of effect work)` time; untouched historical documents are never read.

use sqlx::{Acquire as _, Postgres, Transaction};
use time::OffsetDateTime;

use super::batch::{
    RawTxn, SquashedBoundary, build_boundaries, to_history_transaction, touched_docs,
};
use super::write::apply_prune;
use crate::error::StoreError;
use crate::history::{lock_live_dataset, squash_transactions};
use crate::locks::LockMode;
use crate::log::invalid;
use crate::pool::TrackedPool;

/// Maximum newly expired transactions pruned per dataset per maintenance pass.
const RETENTION_BATCH: i64 = 500;

/// Summary of one retention pass across all live datasets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::history) struct RetentionPass {
    pub(in crate::history) pruned_transactions: u64,
    pub(in crate::history) squashed_documents: u64,
    pub(in crate::history) has_more: bool,
}

/// Prunes up to one bounded batch of expired transactions per live dataset
/// with a finite retention policy in `public.dataset_history`.
pub(in crate::history) async fn prune_retention(
    pool: &TrackedPool,
) -> Result<RetentionPass, StoreError> {
    let datasets = sqlx::query_file!("src/history/retention/datasets.sql")
        .fetch_all(pool)
        .await?;
    let mut total = RetentionPass::default();
    for ds in datasets {
        let pass = prune_dataset(pool, ds.dataset_id, ds.cutoff).await?;
        total.pruned_transactions += pass.pruned_transactions;
        total.squashed_documents += pass.squashed_documents;
        total.has_more |= pass.has_more;
    }
    Ok(total)
}

async fn prune_dataset(
    pool: &TrackedPool,
    ds: i32,
    cutoff: OffsetDateTime,
) -> Result<RetentionPass, StoreError> {
    let mut conn = pool.acquire().await?;
    let mut tx = conn.begin().await?;
    if !lock_live_dataset(&mut tx, ds, "history_retention", LockMode::Exclusive).await? {
        tx.commit().await?;
        return Ok(RetentionPass::default());
    }
    let pruned_through = watermark(&mut *tx, ds).await?;
    let expired = fetch_expired_batch(&mut tx, ds, pruned_through, cutoff).await?;
    let Some(last_expired) = expired.last() else {
        tx.commit().await?;
        return Ok(RetentionPass::default());
    };
    let has_more = i64::try_from(expired.len()).is_ok_and(|n| n >= RETENTION_BATCH);
    let cutoff_seq = last_expired.seq;
    let new_pruned_before = if has_more {
        expired
            .iter()
            .map(|r| r.committed_at)
            .fold(last_expired.committed_at, OffsetDateTime::max)
    } else {
        cutoff
    };
    let pruned_count = count_u64(expired.len())?;
    let all_raw = load_with_prior(&mut tx, ds, pruned_through, expired).await?;
    let (boundaries, squashed_count) = squash_raw(&all_raw)?;

    apply_prune(
        &mut tx,
        ds,
        cutoff_seq,
        new_pruned_before,
        &all_raw,
        &boundaries,
    )
    .await?;
    tx.commit().await?;
    Ok(RetentionPass {
        pruned_transactions: pruned_count,
        squashed_documents: squashed_count,
        has_more,
    })
}

async fn load_with_prior(
    tx: &mut Transaction<'_, Postgres>,
    ds: i32,
    pruned_through: i64,
    expired: Vec<RawTxn>,
) -> Result<Vec<RawTxn>, StoreError> {
    let mut all_raw = if pruned_through > 0 {
        let (bases, ids) = touched_docs(&expired)?;
        fetch_prior_squashed(tx, ds, pruned_through, &bases, &ids).await?
    } else {
        Vec::new()
    };
    all_raw.extend(expired);
    Ok(all_raw)
}

fn squash_raw(all_raw: &[RawTxn]) -> Result<(Vec<SquashedBoundary>, u64), StoreError> {
    let history_txns = all_raw
        .iter()
        .map(to_history_transaction)
        .collect::<Result<Vec<_>, _>>()?;
    let squashed = squash_transactions(&history_txns)?;
    let squashed_count = count_u64(squashed.len())?;
    Ok((build_boundaries(squashed)?, squashed_count))
}

fn count_u64(len: usize) -> Result<u64, StoreError> {
    u64::try_from(len).map_err(|e| invalid("txn_seq.seq", len, e))
}

/// Dataset `ds`'s retention watermark: every log position at or below it
/// was pruned (0: none). One statement, inside a prune's transaction or on
/// the pool (`Store::follow_log`, which tells a pruned stretch from a gap).
pub(crate) async fn watermark<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    ds: i32,
) -> Result<i64, StoreError> {
    let seq = sqlx::query_scalar!(
        r#"SELECT coalesce(
             (SELECT pruned_through_seq FROM public.history_retention WHERE dataset_id = $1),
             0
           ) AS "seq!""#,
        ds
    )
    .fetch_one(executor)
    .await?;
    Ok(seq)
}

async fn fetch_expired_batch(
    tx: &mut Transaction<'_, Postgres>,
    ds: i32,
    pruned_through: i64,
    cutoff: OffsetDateTime,
) -> Result<Vec<RawTxn>, StoreError> {
    Ok(sqlx::query_file_as!(
        RawTxn,
        "src/history/retention/expired_batch.sql",
        ds,
        pruned_through,
        cutoff,
        RETENTION_BATCH
    )
    .fetch_all(&mut **tx)
    .await?)
}

async fn fetch_prior_squashed(
    tx: &mut Transaction<'_, Postgres>,
    ds: i32,
    pruned_through: i64,
    bases: &[String],
    ids: &[String],
) -> Result<Vec<RawTxn>, StoreError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_file_as!(
        RawTxn,
        "src/history/retention/prior_squashed.sql",
        ds,
        pruned_through,
        bases,
        ids
    )
    .fetch_all(&mut **tx)
    .await?)
}
