//! Transaction driver for chunked, resumable bulk imports (`Store::import_job`,
//! `Store::import_job_with`,
//! `Store::import_chunk`, `Store::import_next_chunk`, `Store::finish_import_job`).
//!
//! Human review: store transactions and dataset liveness locking.
//!
//! Complexity: `O(chunk bytes)` per chunk in `O(BATCH_BYTES + largest document)`
//! memory (`O(1)` chunks held); the `public.import_jobs` row is one primary-key
//! update per chunk.

use liberty_core::TransactionId;
use sqlx::{Acquire as _, Postgres, Transaction};
use tokio::task;

use super::checkpoint::{Checkpoint, ChunkReport, CommittedChunk, ImportJob, ImportJobId};
use super::error::ImportError;
use super::open::{create_job, load_job};
use super::rows::{chunk_plan, finish_job, update_checkpoint};
use super::shaping::ShapingFlags;
use super::source::{ResumableSource, SourcePosition};
use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::seed::asset_refs::ImportDocument;
use crate::seed::chunk::{ChunkWritten, write_chunk};
use crate::seed::import::now;
use crate::seed::mode::ImportMode;
use crate::store::Store;
use crate::write::new_transaction_id;

impl Store {
    /// Opens a new chunked import job in `mode` whose documents nothing
    /// reshapes, or resumes `resume` ([`Store::import_job_with`]).
    ///
    /// Complexity: `O(1)`.
    pub async fn import_job(
        &self,
        ds: &DatasetHandle,
        mode: ImportMode,
        resume: Option<ImportJobId>,
    ) -> Result<ImportJob, StoreError> {
        self.import_job_with(ds, mode, &ShapingFlags::default(), resume)
            .await
    }

    /// Opens a new chunked import job in `mode` whose documents `shaping`
    /// reshapes, or resumes `resume` from its last committed [`Checkpoint`]:
    /// refused when the job started in another mode
    /// ([`ImportError::ModeMismatch`]) or with other `shaping`
    /// ([`ImportError::ShapingMismatch`]), before any input is read.
    ///
    /// Complexity: `O(1)` (one primary-key insert or lookup on
    /// `public.import_jobs`).
    pub async fn import_job_with(
        &self,
        ds: &DatasetHandle,
        mode: ImportMode,
        shaping: &ShapingFlags,
        resume: Option<ImportJobId>,
    ) -> Result<ImportJob, StoreError> {
        match resume {
            None => create_job(&self.pool, ds, mode, shaping).await,
            Some(id) => load_job(&self.pool, ds, mode, shaping, id).await,
        }
    }

    /// Writes one chunk of `docs` ending at `at` into `job`'s dataset and
    /// advances `job.checkpoint` in **one** PostgreSQL transaction (exactly
    /// once). On resume, chunks ending at or before `job.checkpoint` are
    /// verified against `prefix_sha256` and skipped without writing.
    ///
    /// Complexity: `O(chunk bytes)` time, `O(BATCH_BYTES + largest document)`
    /// memory (`O(1)` chunks held); one primary-key update on
    /// `public.import_jobs`.
    pub async fn import_chunk<I, D, E>(
        &self,
        job: &mut ImportJob,
        docs: I,
        at: SourcePosition,
        author: &str,
    ) -> Result<ChunkReport, StoreError>
    where
        I: IntoIterator<Item = Result<D, E>>,
        D: Into<ImportDocument>,
        I::IntoIter: Send + 'static,
        E: Send + 'static,
        StoreError: From<E>,
    {
        if let Some(skipped) = check_resume_boundary(job, at)? {
            return Ok(skipped);
        }
        let limit = job.chunk_bytes;
        let (_, report) = run_chunk(
            self,
            job,
            docs.into_iter(),
            author,
            async |mut rest, written| {
                let (rest, overflow) = task::spawn_blocking(move || {
                    let overflow = rest.next().is_some();
                    (rest, overflow)
                })
                .await?;
                if overflow {
                    return Err(ImportError::ChunkTooLarge {
                        bytes: written.bytes,
                        limit,
                    }
                    .into());
                }
                Ok((rest, at))
            },
        )
        .await?;
        Ok(report)
    }

    /// Streams the next chunk (at most `job.chunk_bytes()`, or one oversized
    /// document) from a [`ResumableSource`] and commits documents, log rows
    /// and checkpoint in **one** PostgreSQL transaction, returning the source
    /// positioned at the next chunk. On resume, advances past the committed
    /// prefix and verifies `prefix_sha256` with zero database writes.
    ///
    /// Complexity: `O(chunk bytes)` time, `O(BATCH_BYTES + largest document)`
    /// memory (`O(1)` chunks held); one primary-key update on
    /// `public.import_jobs`.
    pub async fn import_next_chunk<S, D, E>(
        &self,
        job: &mut ImportJob,
        mut source: S,
        author: &str,
    ) -> Result<(S, ChunkReport), StoreError>
    where
        S: Iterator<Item = Result<D, E>> + ResumableSource + Send + 'static,
        D: Into<ImportDocument>,
        E: Send + 'static,
        StoreError: From<E>,
    {
        if !job.prefix_verified {
            source = skip_committed_prefix(job, source).await?;
        }
        run_chunk(self, job, source, author, async |rest, _| {
            let at = rest.position();
            Ok((rest, at))
        })
        .await
    }

    /// Marks `job` finished and deletes its staged `public.import_asset_fields`
    /// and `public.import_asset_refs` rows in one transaction.
    ///
    /// Complexity: `O(staged asset rows)` range deletes + one primary-key
    /// update on `public.import_jobs`.
    pub async fn finish_import_job(&self, job: &ImportJob) -> Result<(), StoreError> {
        finish_job(&self.pool, job).await
    }
}

/// Runs one chunk transaction: opens a transaction, writes the chunk, invokes
/// `finish` to validate the remaining iterator and determine the ending
/// [`SourcePosition`], and commits the checkpoint when any document was read.
async fn run_chunk<S, D, E, F>(
    store: &Store,
    job: &mut ImportJob,
    source: S,
    author: &str,
    finish: F,
) -> Result<(S, ChunkReport), StoreError>
where
    S: Iterator<Item = Result<D, E>> + Send + 'static,
    D: Into<ImportDocument>,
    E: Send + 'static,
    StoreError: From<E>,
    F: AsyncFnOnce(S, &ChunkWritten) -> Result<(S, SourcePosition), StoreError>,
{
    let transaction = new_transaction_id();
    let stamp = now()?;
    let plan = chunk_plan(job, &transaction, &stamp, author)?;
    let mut conn = store.pool.acquire().await?;
    let mut tx = conn.begin().await?;
    let (rest, written) = write_chunk(&mut tx, &plan, source).await?;
    let (rest, at) = finish(rest, &written).await?;
    if written.read == 0 {
        return Ok((rest, ChunkReport::Exhausted));
    }
    let committed = commit_chunk(store, tx, job, written, transaction, at).await?;
    Ok((rest, ChunkReport::Committed(committed)))
}

/// Checks whether a chunk ending at `at` falls before, on, or after `job`'s
/// checkpoint. Returns `Ok(Some(AlreadyCommitted))` when the chunk was already
/// committed and verified, `Ok(None)` when it should be written, or a typed
/// resume error when the prefix or offset disagrees.
fn check_resume_boundary(
    job: &mut ImportJob,
    at: SourcePosition,
) -> Result<Option<ChunkReport>, StoreError> {
    if !job.prefix_verified {
        if at.offset < job.checkpoint.source_offset {
            return Ok(Some(ChunkReport::AlreadyCommitted {
                checkpoint: job.checkpoint,
            }));
        }
        job.verify_prefix(at)?;
        return Ok(Some(ChunkReport::AlreadyCommitted {
            checkpoint: job.checkpoint,
        }));
    }
    if at.offset < job.checkpoint.source_offset {
        return Err(ImportError::OffsetMismatch {
            id: job.id,
            expected: job.checkpoint.source_offset,
            actual: at.offset,
        }
        .into());
    }
    Ok(None)
}

/// Advances `source` on the blocking pool until `source.offset()` reaches
/// `job.checkpoint.source_offset` and verifies the SHA-256 prefix matches.
async fn skip_committed_prefix<S, D, E>(job: &mut ImportJob, mut source: S) -> Result<S, StoreError>
where
    S: Iterator<Item = Result<D, E>> + ResumableSource + Send + 'static,
    E: Send + 'static,
    StoreError: From<E>,
{
    let target = job.checkpoint.source_offset;
    let (source, result) = task::spawn_blocking(move || {
        while source.offset() < target {
            match source.next() {
                Some(Ok(_)) => {}
                Some(Err(error)) => return (source, Err(StoreError::from(error))),
                None => break,
            }
        }
        (source, Ok(()))
    })
    .await?;
    result?;
    job.verify_prefix(source.position())?;
    Ok(source)
}

/// Updates `public.import_jobs`, commits `tx`, advances the in-memory `job`
/// state, and schedules the sequencer when documents were written.
async fn commit_chunk(
    store: &Store,
    mut tx: Transaction<'_, Postgres>,
    job: &mut ImportJob,
    written: ChunkWritten,
    transaction: TransactionId,
    at: SourcePosition,
) -> Result<CommittedChunk, StoreError> {
    if at.offset <= job.checkpoint.source_offset {
        return Err(ImportError::OffsetMismatch {
            id: job.id,
            expected: job.checkpoint.source_offset,
            actual: at.offset,
        }
        .into());
    }
    let next = Checkpoint {
        chunks: job.checkpoint.chunks + 1,
        documents: job.checkpoint.documents + written.read as u64,
        source_offset: at.offset,
        prefix_sha256: at.prefix_sha256,
    };
    let written_txn = (written.written > 0).then_some(transaction);
    update_checkpoint(&mut tx, job, &next, written_txn.as_ref()).await?;
    tx.commit().await?;
    job.checkpoint = next;
    if let Some(txn) = &written_txn {
        job.earlier.insert(txn.to_string());
        store.writer.sequencer.schedule(job.ds.id);
    }
    Ok(CommittedChunk {
        transaction: written_txn,
        written: written.written,
        skipped: written.skipped,
        projected: written.projected,
        checkpoint: next,
    })
}
