//! Bulk import (seed data, benchmarks): validates documents and writes them
//! as one transaction through the transaction log (`documents`, `txn_index`,
//! `txn_log`, `txn_pending`), so the sequencer stamps it like any commit
//! (write-path design D*, §5–6). This module owns the transaction; what
//! it writes is one chunk (`seed::chunk`). Any failure rolls everything
//! back.
//!
//! Memory in this process: `O(BATCH_BYTES + largest document)`. The
//! `txn_log` row itself is built server-side and is bounded by PostgreSQL's
//! 1 GiB field limit (an import larger than that fails as a whole).
//!
//! `txn_index.committed_at`/`txn_log.committed_at` are the import time;
//! a document's given `_updatedAt` is kept as written and may differ from
//! it (the schema's "= `_updatedAt` of the transaction" holds for
//! documents that got the import time).

use liberty_core::{Clock as _, ClockError, TransactionId};
use sqlx::Acquire as _;

use super::chunk::{ChunkPlan, write_chunk};
use super::encode::timestamps::Stamp;
use super::job::SkippedDocument;
use super::mode::ImportMode;
use crate::catalog::DatasetHandle;
use crate::clock::SystemClock;
use crate::documents::DocumentBody;
use crate::error::StoreError;
use crate::pool::TrackedPool;
use crate::store::Store;
use crate::write::new_transaction_id;

/// What an import wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    /// Documents written (created or replaced).
    pub documents: usize,
    /// Projected `_.groups.*` documents read and not written.
    pub projected: Vec<SkippedDocument>,
    /// The one transaction they were written in (every `_rev`).
    pub transaction: TransactionId,
}

impl Store {
    /// Imports `docs` into `ds` as one transaction written by `author`,
    /// streaming: memory stays `O(batch + largest document)` whatever the
    /// import's size (`seed::import`). A `Vec` of bodies imports as
    /// `docs.into_iter().map(Ok::<_, Infallible>)`; an NDJSON file as
    /// [`read_ndjson`](crate::read_ndjson). Nothing is written when any
    /// document is invalid or the source fails; existing ids are replaced
    /// (`createOrReplace`). Chunked, resumable imports: `seed::job`.
    pub async fn import<I, E>(
        &self,
        ds: &DatasetHandle,
        docs: I,
        author: &str,
    ) -> Result<ImportReport, StoreError>
    where
        I: IntoIterator<Item = Result<DocumentBody, E>>,
        I::IntoIter: Send + 'static,
        E: Send + 'static,
        StoreError: From<E>,
    {
        let transaction = new_transaction_id();
        let now = now()?;
        let plan = ChunkPlan {
            ds,
            transaction: &transaction,
            now: &now,
            author,
            mode: ImportMode::CreateOrReplace,
            budget: u64::MAX,
            first: 0,
            job: None,
        };
        let mut conn = self.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let (_, chunk) = write_chunk(&mut tx, &plan, docs.into_iter()).await?;
        let written = chunk.written;
        if written == 0 {
            return Err(StoreError::InvalidDocument {
                id: "(none)".to_owned(),
                reason: "an import needs at least one document".to_owned(),
            });
        }
        tx.commit().await?;
        Ok(ImportReport {
            documents: written,
            projected: chunk.projected,
            transaction,
        })
    }
}

/// The import's time: the current instant in whole seconds (UTC).
pub(crate) fn now() -> Result<Stamp, StoreError> {
    let stamp = Stamp::canonical(SystemClock.now()).map_err(ClockError::from)?;
    Ok(stamp)
}

/// Whether `ds` holds no document (published, draft or version). One
/// index probe: `EXISTS` stops at the first row of the primary key.
pub(crate) async fn is_empty(pool: &TrackedPool, ds: &DatasetHandle) -> Result<bool, StoreError> {
    let mut conn = pool.acquire().await?;
    let row = sqlx::query!(
        r#"SELECT NOT EXISTS (SELECT 1 FROM public.documents WHERE dataset_id = $1) AS "empty!""#,
        ds.id,
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(row.empty)
}
