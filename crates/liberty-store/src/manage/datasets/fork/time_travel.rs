//! Time-travel reconstruction for dataset forks (`ForkPoint::Time` /
//! `ForkPoint::Revision`), reusing `log::document_after` and `documents::shadow`.
//! Runs under Step 0 `FOR SHARE`, Tier 1 `(Dataset, source_id)` Shared, and
//! Tier 2 `(Sequencer, source_id)` Shared; fails closed on retention-pruned or
//! unknown points.

use liberty_core::{DocumentId, ProjectId, TransactionId};
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::batch::{BatchWrite, InsertBatch, insert_batch};
use super::{ForkDataset, ForkPoint};
use crate::error::StoreError;
use crate::log::{Seq, document_after, invalid};
use crate::manage::scope::TenantScope;

/// Bounded number of historical documents reconstructed and inserted per batch.
const TIME_TRAVEL_BATCH: i64 = 256;

/// Validated, unpruned time-travel bounds for scanning `public.txn_docs`.
pub(super) struct ResolvedPoint {
    /// Upper bound on `txn_docs.seq` (exact revision seq, or `durable_seq_ceiling` for time).
    max_seq: i64,
    /// Optional inclusive `committed_at` bound (`Some` for time forks, `None` for revision forks).
    until: Option<OffsetDateTime>,
    /// Fixed resolved log sequence for revision forks (`None` for time forks until scanned).
    fixed_source_seq: Option<u64>,
}

/// Summary of documents written by [`copy_at_point`].
pub(super) struct TimeTravelCounts {
    pub(super) documents_copied: u64,
    pub(super) assets_linked: u64,
    pub(super) source_seq: Option<u64>,
}

/// Validates `point` against `source_id`'s retention watermark and sequenced log.
/// Fails closed with [`StoreError::HistoryPruned`] or [`StoreError::RevisionNotFound`].
pub(super) async fn resolve_point(
    conn: &mut PgConnection,
    scope: &TenantScope,
    project: &ProjectId,
    source_id: i32,
    point: &ForkPoint,
) -> Result<ResolvedPoint, StoreError> {
    let projects = scope.project_ids();
    let meta = sqlx::query!(
        r#"SELECT coalesce(r.pruned_through_seq, 0) AS "pruned_through_seq!",
                  r.pruned_before,
                  (SELECT liberty_write.durable_seq_ceiling(d.dataset_id)) AS "durable_ceiling!"
           FROM public.projects p
           JOIN public.live_datasets d ON d.project_id = p.project_id AND d.dataset_id = $3
           LEFT JOIN public.history_retention r ON r.dataset_id = d.dataset_id
           WHERE p.project_id = ANY($1) AND p.project_id = $2"#,
        &projects as &[&str],
        project.as_ref(),
        source_id,
    )
    .fetch_one(&mut *conn)
    .await?;

    match point {
        ForkPoint::Time(ts) => {
            let until = ts.to_offset_date_time();
            if meta.pruned_before.is_some_and(|pb| until <= pb)
                || (meta.pruned_through_seq > 0 && meta.pruned_before.is_none())
            {
                return Err(StoreError::HistoryPruned);
            }
            Ok(ResolvedPoint {
                max_seq: meta.durable_ceiling,
                until: Some(until),
                fixed_source_seq: None,
            })
        }
        ForkPoint::Revision(txn) => {
            let seq = lookup_revision_seq(
                conn,
                &projects,
                project,
                source_id,
                txn,
                meta.durable_ceiling,
            )
            .await?;
            if seq <= meta.pruned_through_seq {
                return Err(StoreError::HistoryPruned);
            }
            let fixed = u64::try_from(seq).map_err(|e| invalid("txn_seq.seq", seq, e))?;
            Ok(ResolvedPoint {
                max_seq: seq,
                until: None,
                fixed_source_seq: Some(fixed),
            })
        }
    }
}

async fn lookup_revision_seq(
    conn: &mut PgConnection,
    projects: &[&str],
    project: &ProjectId,
    source_id: i32,
    txn: &TransactionId,
    durable_ceiling: i64,
) -> Result<i64, StoreError> {
    sqlx::query_scalar!(
        r#"SELECT s.seq AS "seq!"
           FROM public.projects p
           JOIN public.live_datasets d ON d.project_id = p.project_id AND d.dataset_id = $3
           JOIN public.txn_seq s ON s.dataset_id = d.dataset_id AND s.txn_id = $4
           WHERE p.project_id = ANY($1) AND p.project_id = $2
             AND s.seq <= $5"#,
        projects as &[&str],
        project.as_ref(),
        source_id,
        txn.as_str(),
        durable_ceiling,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| StoreError::RevisionNotFound(txn.to_string()))
}

/// Reconstructs every live document in `source_id` at `point` via
/// [`document_after`] in bounded keyset-paginated batches and bulk-inserts them
/// into `target_id` with baseline `txn_log` entries.
pub(super) async fn copy_at_point(
    conn: &mut PgConnection,
    write: &BatchWrite<'_>,
    request: &ForkDataset<'_>,
    source_id: i32,
    point: &ResolvedPoint,
) -> Result<TimeTravelCounts, StoreError> {
    let mut cursor = BatchCursor::default();
    let (mut documents_copied, mut assets_linked) = (0u64, 0u64);
    let mut max_seq = point.fixed_source_seq;
    loop {
        let entries = fetch_candidate_batch(
            conn,
            write.scope,
            request.project,
            source_id,
            point,
            &cursor,
        )
        .await?;
        let batch_len = entries.len();
        if batch_len == 0 {
            break;
        }
        cursor.advance(entries.last());
        let mut batch = InsertBatch::new();
        for entry in entries {
            let (doc_id, seq, txn) = parse_entry(&entry)?;
            max_seq = Some(max_seq.map_or(seq.get(), |cur| cur.max(seq.get())));
            let Some(mut doc) = document_after(&mut *conn, source_id, &doc_id, seq, &txn).await?
            else {
                continue;
            };
            if batch.push_for_fork(&entry.doc_id, &mut doc, request)? {
                assets_linked += 1;
            }
        }
        if !batch.ids.is_empty() {
            documents_copied += u64::try_from(batch.ids.len())
                .map_err(|e| invalid("documents.count", batch.ids.len(), e))?;
            insert_batch(conn, write, batch).await?;
        }
        if i64::try_from(batch_len).is_ok_and(|n| n < TIME_TRAVEL_BATCH) {
            break;
        }
    }
    Ok(TimeTravelCounts {
        documents_copied,
        assets_linked,
        source_seq: max_seq,
    })
}

struct CandidateWrite {
    base_id: String,
    doc_id: String,
    seq: i64,
    txn_id: String,
}

/// Non-nullable keyset cursor (`("", "")` on the first page; valid base/doc ids
/// are always non-empty) so `(w.base_id, w.doc_id) > ($6, $7)` always pushes
/// directly into the `txn_docs_doc_seq` B-tree seek even under generic plans.
#[derive(Default)]
struct BatchCursor {
    base_id: String,
    doc_id: String,
}

impl BatchCursor {
    fn advance(&mut self, last: Option<&CandidateWrite>) {
        if let Some(row) = last {
            self.base_id.clone_from(&row.base_id);
            self.doc_id.clone_from(&row.doc_id);
        }
    }
}

/// Index-only keyset scan on `txn_docs_doc_seq (dataset_id, base_id, doc_id,
/// seq DESC) INCLUDE (txn_id, prev_rev, committed_at)`: picks the newest write
/// in log order matching `point` for each document in the batch.
async fn fetch_candidate_batch(
    conn: &mut PgConnection,
    scope: &TenantScope,
    project: &ProjectId,
    source_id: i32,
    point: &ResolvedPoint,
    cursor: &BatchCursor,
) -> Result<Vec<CandidateWrite>, StoreError> {
    Ok(sqlx::query_as!(
        CandidateWrite,
        r#"SELECT DISTINCT ON (w.base_id, w.doc_id)
                  w.base_id AS "base_id!", w.doc_id AS "doc_id!",
                  w.seq AS "seq!", w.txn_id AS "txn_id!"
           FROM public.projects p
           JOIN public.live_datasets d ON d.project_id = p.project_id AND d.dataset_id = $3
           JOIN public.txn_docs w ON w.dataset_id = d.dataset_id
           WHERE p.project_id = ANY($1) AND p.project_id = $2
             AND w.seq <= $4
             AND ($5::timestamptz IS NULL OR w.committed_at <= $5)
             AND (w.base_id, w.doc_id) > ($6, $7)
           ORDER BY w.base_id ASC, w.doc_id ASC, w.seq DESC
           LIMIT $8"#,
        &scope.project_ids() as &[&str],
        project.as_ref(),
        source_id,
        point.max_seq,
        point.until,
        cursor.base_id.as_str(),
        cursor.doc_id.as_str(),
        TIME_TRAVEL_BATCH,
    )
    .fetch_all(&mut *conn)
    .await?)
}

fn parse_entry(entry: &CandidateWrite) -> Result<(DocumentId, Seq, TransactionId), StoreError> {
    let doc_id = entry
        .doc_id
        .parse()
        .map_err(|e| invalid("txn_docs.doc_id", &entry.doc_id, e))?;
    let seq =
        Seq::from(u64::try_from(entry.seq).map_err(|e| invalid("txn_docs.seq", entry.seq, e))?);
    let txn = entry
        .txn_id
        .parse()
        .map_err(|e| invalid("txn_docs.txn_id", &entry.txn_id, e))?;
    Ok((doc_id, seq, txn))
}
