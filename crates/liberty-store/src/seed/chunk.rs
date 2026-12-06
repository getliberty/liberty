//! One chunk of an import inside its database transaction: per batch of at
//! most `BATCH_BYTES` input (`encode::batch`), validation runs on the
//! blocking pool, the mode resolves the batch's existing ids
//! (`seed::mode`: `DELETE … RETURNING` of the rows it replaces, or the ids
//! it refuses or skips), the effects and `COPY` payloads are built on the
//! blocking pool, and two binary `COPY`s write the documents and a
//! transaction-scoped staging table (`ord`, `id`, `prev_rev`, `effect`).
//! The asset ids its written documents point at go through a third
//! staging table into `public.import_asset_refs` (`seed::asset_refs`).
//! At the end PostgreSQL assembles the one `txn_log` row (mutations from
//! the stored bodies, effects from staging) and, last, the `txn_index` and
//! `txn_pending` rows sharing one `pg_current_wal_insert_lsn()`. No
//! `NOTIFY`: the sequencer sends it, one event per written document. The
//! caller owns the transaction (`seed::import`, `seed::job`) and commits
//! or rolls back.
//!
//! Complexity: `O(chunk bytes)` time; memory in this process
//! `O(BATCH_BYTES + largest document)` whatever the chunk's size (one batch
//! is held at a time). The `txn_log` row is built server-side and bounded
//! by PostgreSQL's 1 GiB field limit, which `ImportLimits::chunk_bytes`
//! keeps a chunk well under.
//!
//! Runtime statements (static text, decision `2026-12-12-sql-structure-rules`
//! rule 2 exception): they read the transaction's temp table, which
//! `query!` cannot check at build time, or are `COPY`.

use liberty_core::TransactionId;
use sqlx::PgConnection;
use tokio::task;

use super::asset_refs::ImportDocument;
use super::encode::batch::{BATCH_BYTES, encode, read_batch};
use super::encode::copy::copy_in;
use super::encode::timestamps::Stamp;
use super::job::{ImportJob, SkippedDocument, lock_chunk};
use super::mode::{ImportMode, resolve};
use crate::catalog::DatasetHandle;
use crate::error::StoreError;

const CREATE_STAGING: &str = "CREATE TEMP TABLE import_staging (
    ord int NOT NULL, id text COLLATE \"C\" NOT NULL,
    prev_rev text NOT NULL, effect text NOT NULL) ON COMMIT DROP";
const COPY_DOCUMENTS: &str = "COPY public.documents (dataset_id, id, type, rev, body, idx, \
                              created_at, updated_at) FROM STDIN (FORMAT binary)";
const COPY_STAGING: &str =
    "COPY import_staging (ord, id, prev_rev, effect) FROM STDIN (FORMAT binary)";
const CREATE_REF_STAGING: &str = "CREATE TEMP TABLE import_ref_staging (
    asset_id text COLLATE \"C\" NOT NULL) ON COMMIT DROP";
const COPY_REF_STAGING: &str = "COPY import_ref_staging (asset_id) FROM STDIN (FORMAT binary)";
const INSERT_REFS: &str = "INSERT INTO public.import_asset_refs (job_id, asset_id, referenced)
    SELECT DISTINCT $1::uuid, asset_id, true FROM import_ref_staging
    ON CONFLICT (job_id, asset_id) DO UPDATE SET referenced = true
    WHERE NOT public.import_asset_refs.referenced";
const INSERT_LOG: &str = r#"INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
    SELECT $1, $2, $3, $4,
      '[' || string_agg('{"' || $5::text || '":' || d.body || '}', ',' ORDER BY s.ord) || ']',
      '{' || string_agg(to_json(s.id)::text || ':' || s.effect, ',' ORDER BY s.ord) || '}'
    FROM import_staging s JOIN public.documents d ON d.dataset_id = $1 AND d.id = s.id"#;
const INSERT_INDEX_AND_PENDING: &str = "WITH lsn AS (SELECT pg_current_wal_insert_lsn() AS hint),
    staged AS (SELECT array_agg(id ORDER BY ord) AS doc_ids,
                      array_agg(prev_rev ORDER BY ord) AS prev_revs FROM import_staging),
    indexed AS (
      INSERT INTO public.txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
      SELECT $1, $2, $3, hint, doc_ids, prev_revs FROM lsn, staged)
    INSERT INTO public.txn_pending (dataset_id, hint_lsn, txn_id) SELECT $1, hint, $2 FROM lsn";

/// What one chunk is written as.
#[derive(Debug)]
pub(crate) struct ChunkPlan<'a> {
    /// Into this dataset.
    pub(crate) ds: &'a DatasetHandle,
    /// As this transaction (every written `_rev`), at `now`, by `author`.
    pub(crate) transaction: &'a TransactionId,
    pub(crate) now: &'a Stamp,
    pub(crate) author: &'a str,
    /// What an existing id does.
    pub(crate) mode: ImportMode,
    /// Input bytes after which the chunk closes (at the next document
    /// boundary, so a chunk holds less than `budget` + one document).
    pub(crate) budget: u64,
    /// Documents the import read before this chunk (their numbering).
    pub(crate) first: usize,
    /// The job whose `public.import_asset_refs` the written documents'
    /// asset references go to (`None`: the one-shot import, whose
    /// documents carry none).
    pub(crate) job: Option<&'a ImportJob>,
}

impl ChunkPlan<'_> {
    /// Whether `rev` is a revision this import wrote.
    pub(crate) fn wrote(&self, rev: &str) -> bool {
        rev == self.transaction.as_str() || self.job.is_some_and(|job| job.earlier.contains(rev))
    }
}

/// What one chunk did.
#[derive(Debug, Default)]
pub(crate) struct ChunkWritten {
    /// Documents read from the source (written or skipped).
    pub(crate) read: usize,
    /// Documents written.
    pub(crate) written: usize,
    /// Documents skipped (`CreateIfNotExists`).
    pub(crate) skipped: Vec<SkippedDocument>,
    /// Projected `_.groups.*` documents read and not written.
    pub(crate) projected: Vec<SkippedDocument>,
    /// Input JSON bytes consumed by this chunk.
    pub(crate) bytes: u64,
}

/// Writes the next chunk of `source` into `tx` (documents, then its log
/// rows when it wrote any) and returns the source with what it did.
pub(crate) async fn write_chunk<I, D, E>(
    tx: &mut PgConnection,
    plan: &ChunkPlan<'_>,
    mut source: I,
) -> Result<(I, ChunkWritten), StoreError>
where
    I: Iterator<Item = Result<D, E>> + Send + 'static,
    D: Into<ImportDocument>,
    E: Send + 'static,
    StoreError: From<E>,
{
    lock_chunk(tx, plan.ds, plan.job).await?;
    sqlx::query(CREATE_STAGING)
        .persistent(false)
        .execute(&mut *tx)
        .await?;
    let mut out = ChunkWritten::default();
    let mut refs = RefStaging::default();
    let mut bytes: u64 = 0;
    while bytes < plan.budget {
        let limit = batch_limit(plan, bytes)?;
        let (first, txn, at) = (
            plan.first + out.read,
            plan.transaction.clone(),
            plan.now.clone(),
        );
        let (rest, batch) = task::spawn_blocking(move || {
            let batch = read_batch(&mut source, first, limit, &txn, &at);
            (source, batch)
        })
        .await?;
        source = rest;
        let Some(mut batch) = batch? else { break };
        bytes += batch.bytes as u64;
        out.read += batch.read;
        out.projected.append(&mut batch.projected);
        let resolved = resolve(tx, plan, &mut batch).await?;
        out.skipped.extend(resolved.skipped);
        let count = batch.docs.len();
        if count == 0 {
            continue;
        }
        let (dataset, txn, ord) = (plan.ds.id, plan.transaction.clone(), out.written);
        let previous = resolved.previous;
        let encoded =
            task::spawn_blocking(move || encode(batch, &previous, dataset, ord, &txn)).await??;
        copy_in(tx, COPY_DOCUMENTS, encoded.documents).await?;
        copy_in(tx, COPY_STAGING, encoded.staging).await?;
        refs.copy(tx, plan, encoded.refs).await?;
        out.written += count;
    }
    out.bytes = bytes;
    refs.record(tx, plan).await?;
    if out.written > 0 {
        write_log(tx, plan).await?;
    }
    Ok((source, out))
}

/// Input bytes the next batch may read: what is left of the chunk's
/// budget after `bytes`, at most `BATCH_BYTES`.
fn batch_limit(plan: &ChunkPlan<'_>, bytes: u64) -> Result<usize, StoreError> {
    let remaining = (plan.budget - bytes).min(BATCH_BYTES as u64);
    usize::try_from(remaining).map_err(|error| StoreError::InvalidStoredValue {
        column: "import.chunk_bytes",
        value: remaining.to_string(),
        reason: error.to_string(),
    })
}

/// The chunk's asset references, staged batch by batch, then recorded
/// once in `public.import_asset_refs` (distinct, `ON CONFLICT DO NOTHING`
/// unless only a refused upload had added the row).
#[derive(Debug, Default)]
struct RefStaging {
    staged: bool,
}

impl RefStaging {
    async fn copy(
        &mut self,
        tx: &mut PgConnection,
        plan: &ChunkPlan<'_>,
        rows: Option<Vec<u8>>,
    ) -> Result<(), StoreError> {
        let Some(rows) = rows else { return Ok(()) };
        if plan.job.is_none() {
            return Err(StoreError::InvalidDocument {
                id: "(asset references)".to_owned(),
                reason: "asset references need an import job (`Store::import_job`)".to_owned(),
            });
        }
        if !self.staged {
            sqlx::query(CREATE_REF_STAGING)
                .persistent(false)
                .execute(&mut *tx)
                .await?;
            self.staged = true;
        }
        copy_in(tx, COPY_REF_STAGING, rows).await
    }

    async fn record(self, tx: &mut PgConnection, plan: &ChunkPlan<'_>) -> Result<(), StoreError> {
        let (true, Some(job)) = (self.staged, plan.job) else {
            return Ok(());
        };
        sqlx::query(INSERT_REFS)
            .persistent(false)
            .bind(job.id.as_uuid())
            .execute(&mut *tx)
            .await?;
        Ok(())
    }
}

/// The `txn_log` row, then (last) `txn_index` and `txn_pending` with one
/// `hint_lsn` taken after every other write of the transaction.
async fn write_log(tx: &mut PgConnection, plan: &ChunkPlan<'_>) -> Result<(), StoreError> {
    sqlx::query(INSERT_LOG)
        .persistent(false)
        .bind(plan.ds.id)
        .bind(plan.transaction.as_str())
        .bind(plan.now.at)
        .bind(plan.author)
        .bind(plan.mode.as_str())
        .execute(&mut *tx)
        .await?;
    sqlx::query(INSERT_INDEX_AND_PENDING)
        .persistent(false)
        .bind(plan.ds.id)
        .bind(plan.transaction.as_str())
        .bind(plan.now.at)
        .execute(&mut *tx)
        .await?;
    Ok(())
}
