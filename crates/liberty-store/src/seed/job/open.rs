//! Opening an import job's `public.import_jobs` row: a new one at the
//! starting checkpoint, or an existing one for resume, refused when its
//! mode or its document-shaping options differ from the resume's.
//!
//! Human review: see [`crate::locks`] for the lock order.

use std::collections::HashSet;

use liberty_core::Limits;
use sqlx::Acquire as _;

use super::checkpoint::{Checkpoint, ImportJob, ImportJobId};
use super::error::ImportError;
use super::rows::{decode_sha256, decode_u64, lock_live_dataset};
use super::shaping::ShapingFlags;
use super::source::SourceOffset;
use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::pool::TrackedPool;
use crate::seed::mode::ImportMode;

/// Inserts a fresh `public.import_jobs` row at the starting checkpoint.
pub(crate) async fn create_job(
    pool: &TrackedPool,
    ds: &DatasetHandle,
    mode: ImportMode,
    shaping: &ShapingFlags,
) -> Result<ImportJob, StoreError> {
    let id = ImportJobId::generate();
    let checkpoint = Checkpoint::start();
    let mut conn = pool.acquire().await?;
    let mut tx = conn.begin().await?;
    lock_live_dataset(&mut tx, ds).await?;
    sqlx::query!(
        "INSERT INTO public.import_jobs
           (job_id, dataset_id, mode, chunks, documents, source_offset, prefix_sha256, shaping)
         VALUES ($1, $2, $3, 0, 0, 0, $4, $5)",
        id.as_uuid(),
        ds.id,
        mode.as_str(),
        checkpoint.prefix_sha256.as_bytes().as_slice(),
        shaping.names(),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ImportJob {
        id,
        attempt: id.as_uuid(),
        checkpoint,
        ds: ds.clone(),
        mode,
        chunk_bytes: Limits::DEFAULT.import.chunk_bytes,
        earlier: HashSet::new(),
        prefix_verified: true,
    })
}

/// Loads an existing `public.import_jobs` row for resume, validating dataset,
/// mode, shaping and unfinished status.
pub(crate) async fn load_job(
    pool: &TrackedPool,
    ds: &DatasetHandle,
    mode: ImportMode,
    shaping: &ShapingFlags,
    id: ImportJobId,
) -> Result<ImportJob, StoreError> {
    let mut conn = pool.acquire().await?;
    let mut tx = conn.begin().await?;
    lock_live_dataset(&mut tx, ds).await?;
    let Some(row) = sqlx::query!(
        "SELECT mode, chunks, documents, source_offset, prefix_sha256, transactions, finished_at,
                shaping
           FROM public.import_jobs
          WHERE job_id = $1 AND dataset_id = $2",
        id.as_uuid(),
        ds.id,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Err(ImportError::JobNotFound { id }.into());
    };
    tx.commit().await?;
    if row.finished_at.is_some() {
        return Err(ImportError::JobFinished { id }.into());
    }
    let stored_mode = check_options(id, &row.mode, row.shaping, mode, shaping)?;
    let checkpoint = Checkpoint {
        chunks: decode_u64("import_jobs.chunks", row.chunks)?,
        documents: decode_u64("import_jobs.documents", row.documents)?,
        source_offset: SourceOffset::new(decode_u64(
            "import_jobs.source_offset",
            row.source_offset,
        )?),
        prefix_sha256: decode_sha256(&row.prefix_sha256)?,
    };
    let prefix_verified =
        checkpoint.chunks == 0 && checkpoint.source_offset == SourceOffset::new(0);
    Ok(ImportJob {
        id,
        attempt: uuid::Uuid::now_v7(),
        checkpoint,
        ds: ds.clone(),
        mode: stored_mode,
        chunk_bytes: Limits::DEFAULT.import.chunk_bytes,
        earlier: row.transactions.into_iter().collect(),
        prefix_verified,
    })
}

/// The job's stored mode, when a resume in `mode` with `shaping` may
/// continue it (the mode and the shaping options it started with).
fn check_options(
    id: ImportJobId,
    stored_mode: &str,
    stored_shaping: Vec<String>,
    mode: ImportMode,
    shaping: &ShapingFlags,
) -> Result<ImportMode, StoreError> {
    let started_mode =
        ImportMode::from_name(stored_mode).ok_or_else(|| StoreError::InvalidStoredValue {
            column: "import_jobs.mode",
            value: stored_mode.to_owned(),
            reason: "unknown import mode".to_owned(),
        })?;
    if started_mode != mode {
        return Err(ImportError::ModeMismatch {
            id,
            expected: started_mode,
            actual: mode,
        }
        .into());
    }
    let started = ShapingFlags::from_stored(stored_shaping);
    if &started != shaping {
        let resumed = shaping.clone();
        return Err(ImportError::ShapingMismatch {
            id,
            started,
            resumed,
        }
        .into());
    }
    Ok(started_mode)
}
