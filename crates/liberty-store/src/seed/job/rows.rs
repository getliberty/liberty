//! PostgreSQL row operations for `public.import_jobs` (locking, the
//! checkpoint update, finishing; opening a job: `open`) and the dataset
//! liveness lock shared by chunk writes, job lifecycle and asset staging.
//!
//! Human review: see [`crate::locks`] for the lock order.

use liberty_core::{Sha256Hex, TransactionId};
use sqlx::{Acquire as _, PgConnection};

use super::checkpoint::{Checkpoint, ImportJob};
use super::error::ImportError;
use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::locks::{self, LockClass, LockMode};
use crate::mirror::ensure_not_mirrored_dataset;
use crate::pool::TrackedPool;
use crate::seed::chunk::ChunkPlan;
use crate::seed::encode::timestamps::Stamp;

/// Prevents tombstoning and purge until the transaction ends ([`crate::locks`]),
/// and refuses writes targeting an active read-only mirror replica (`OL005`).
pub(crate) async fn lock_live_dataset(
    tx: &mut PgConnection,
    ds: &DatasetHandle,
) -> Result<(), StoreError> {
    locks::lock_live_dataset_row(tx, ds).await?;
    locks::dataset_live_lock(tx, ds.id).await?;
    ensure_not_mirrored_dataset(tx, ds).await?;
    Ok(())
}

/// Take Tier 1 exclusively from the start. Upgrading a shared lock here
/// could deadlock two imports. The mirror check, job and document rows always
/// come after Tier 1.
pub(in crate::seed) async fn lock_chunk(
    tx: &mut PgConnection,
    ds: &DatasetHandle,
    job: Option<&ImportJob>,
) -> Result<(), StoreError> {
    locks::lock_live_dataset_row(tx, ds).await?;
    locks::take(tx, LockClass::Dataset, ds.id, LockMode::Exclusive).await?;
    ensure_not_mirrored_dataset(tx, ds).await?;
    if let Some(job) = job {
        lock_job_row(tx, job, true).await?;
    }
    Ok(())
}

/// Locks `job`'s row `FOR UPDATE`, refusing a missing, finished, or
/// concurrently advanced job. `O(1)` primary-key probe.
pub(crate) async fn lock_job_row(
    tx: &mut PgConnection,
    job: &ImportJob,
    check_chunks: bool,
) -> Result<(), StoreError> {
    let Some(row) = sqlx::query!(
        "SELECT chunks, finished_at
           FROM public.import_jobs
          WHERE job_id = $1 AND dataset_id = $2
            FOR UPDATE",
        job.id.as_uuid(),
        job.ds.id,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Err(ImportError::JobNotFound { id: job.id }.into());
    };
    if row.finished_at.is_some() {
        return Err(ImportError::JobFinished { id: job.id }.into());
    }
    if check_chunks {
        let actual_chunks = decode_u64("import_jobs.chunks", row.chunks)?;
        if actual_chunks != job.checkpoint.chunks {
            return Err(ImportError::ConcurrentJobUpdate {
                id: job.id,
                expected_chunks: job.checkpoint.chunks,
                actual_chunks,
            }
            .into());
        }
    }
    Ok(())
}

/// Advances the job's checkpoint row inside the chunk's transaction (one PK
/// update, `O(1)`).
pub(crate) async fn update_checkpoint(
    tx: &mut PgConnection,
    job: &ImportJob,
    next: &Checkpoint,
    written_txn: Option<&TransactionId>,
) -> Result<(), StoreError> {
    let chunks = encode_i64("import_jobs.chunks", next.chunks)?;
    let documents = encode_i64("import_jobs.documents", next.documents)?;
    let offset = encode_i64("import_jobs.source_offset", next.source_offset.get())?;
    let txn_text = written_txn.map(TransactionId::as_str);
    sqlx::query!(
        "UPDATE public.import_jobs
            SET chunks = $2,
                documents = $3,
                source_offset = $4,
                prefix_sha256 = $5,
                transactions = CASE
                  WHEN $6::text IS NULL THEN transactions
                  ELSE array_append(transactions, $6)
                END,
                updated_at = now()
          WHERE job_id = $1 AND dataset_id = $7",
        job.id.as_uuid(),
        chunks,
        documents,
        offset,
        next.prefix_sha256.as_bytes().as_slice(),
        txn_text,
        job.ds.id,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Runs `op` inside one transaction holding the dataset liveness lock and the
/// job row lock (`FOR UPDATE`, rejecting missing or finished jobs), committing
/// on `Ok`.
pub(crate) async fn with_locked_job<T>(
    pool: &TrackedPool,
    job: &ImportJob,
    op: impl AsyncFnOnce(&mut PgConnection) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let mut conn = pool.acquire().await?;
    let mut tx = conn.begin().await?;
    lock_live_dataset(&mut tx, &job.ds).await?;
    lock_job_row(&mut tx, job, false).await?;
    let out = op(&mut tx).await?;
    tx.commit().await?;
    Ok(out)
}

/// Deletes the job's staged asset rows and marks `job` finished in one
/// transaction.
pub(crate) async fn finish_job(pool: &TrackedPool, job: &ImportJob) -> Result<(), StoreError> {
    with_locked_job(pool, job, async |tx| {
        sqlx::query!(
            "DELETE FROM public.import_asset_fields WHERE job_id = $1",
            job.id.as_uuid(),
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "DELETE FROM public.import_asset_refs WHERE job_id = $1",
            job.id.as_uuid(),
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE public.import_jobs
                SET finished_at = now(), updated_at = now()
              WHERE job_id = $1 AND dataset_id = $2",
            job.id.as_uuid(),
            job.ds.id,
        )
        .execute(&mut *tx)
        .await?;
        Ok(())
    })
    .await
}

pub(super) fn decode_u64(column: &'static str, value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|error| StoreError::InvalidStoredValue {
        column,
        value: value.to_string(),
        reason: error.to_string(),
    })
}

fn encode_i64(column: &'static str, value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|error| StoreError::InvalidStoredValue {
        column,
        value: value.to_string(),
        reason: error.to_string(),
    })
}

pub(super) fn chunk_plan<'a>(
    job: &'a ImportJob,
    transaction: &'a TransactionId,
    stamp: &'a Stamp,
    author: &'a str,
) -> Result<ChunkPlan<'a>, StoreError> {
    let first = usize::try_from(job.checkpoint.documents).map_err(|error| {
        StoreError::InvalidStoredValue {
            column: "import_jobs.documents",
            value: job.checkpoint.documents.to_string(),
            reason: error.to_string(),
        }
    })?;
    Ok(ChunkPlan {
        ds: &job.ds,
        transaction,
        now: stamp,
        author,
        mode: job.mode,
        budget: job.chunk_bytes,
        first,
        job: Some(job),
    })
}

pub(super) fn decode_sha256(bytes: &[u8]) -> Result<Sha256Hex, StoreError> {
    let fixed: [u8; 32] = bytes
        .try_into()
        .map_err(|error| StoreError::InvalidStoredValue {
            column: "import_jobs.prefix_sha256",
            value: format!("{} bytes", bytes.len()),
            reason: format!("expected 32 bytes: {error}"),
        })?;
    Ok(Sha256Hex::from_bytes(fixed))
}
