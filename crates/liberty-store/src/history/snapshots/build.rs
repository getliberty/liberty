//! Bounded incremental snapshot builder (`public.history_snapshots`, migration
//! 0073; M5 Task H2).
//!
//! For each live dataset (`public.live_datasets`), scans up to
//! `SNAPSHOT_SCAN_BATCH` newly sequenced transactions past
//! `history_retention.snapshot_scanned_seq`, collects their distinct touched
//! document ids, asks in one statement which are due, replays each due
//! document's `apply` patches forward once in
//! memory via [`crate::log::apply_effect`] without holding locks, and persists
//! the batch under shared `dataset_lock_class` → `seq_lock_class` locks
//! (`io::persist_batch`).
//!
//! Complexity: `O(SNAPSHOT_SCAN_BATCH)` scan + `O(W · edit)` single forward
//! pass per caught-up document (incremental upkeep is `O(every)` per new
//! snapshot, independent of total history length).

use std::collections::HashSet;
use std::num::NonZeroU32;

use liberty_core::{DocumentId, Rev, TransactionId};
use liberty_mendoza::Patch;
use liberty_value::Value;

use super::io::{
    DocWrite, NewSnapshot, current_scanned_seq, due_documents, fetch_doc_writes, latest_snapshot,
    live_datasets, persist_batch, scan_docs,
};
use crate::error::StoreError;
use crate::log::{Seq, apply_effect, document_after, invalid};
use crate::pool::TrackedPool;

/// Maximum sequenced transactions scanned per dataset per maintenance pass.
const SNAPSHOT_SCAN_BATCH: i64 = 1_000;

/// Maximum snapshots built for one document in one pass (25 × 200 = 5,000 writes).
const MAX_SNAPS_PER_DOC_PER_PASS: i64 = 25;

/// Summary of one snapshot-building pass across all live datasets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::history) struct SnapshotPass {
    pub(in crate::history) snapshots_written: u64,
    pub(in crate::history) has_more: bool,
}

/// Builds periodic document snapshots every `every` revisions across all live
/// datasets (bounded per pass).
pub(in crate::history) async fn build_snapshots(
    pool: &TrackedPool,
    every: NonZeroU32,
) -> Result<SnapshotPass, StoreError> {
    let datasets = live_datasets(pool).await?;
    let mut total = SnapshotPass::default();
    for ds in datasets {
        let pass = build_dataset_snapshots(pool, ds, every).await?;
        total.snapshots_written += pass.snapshots_written;
        total.has_more |= pass.has_more;
    }
    Ok(total)
}

async fn build_dataset_snapshots(
    pool: &TrackedPool,
    ds: i32,
    every: NonZeroU32,
) -> Result<SnapshotPass, StoreError> {
    let scanned_seq = current_scanned_seq(pool, ds).await?;
    let batch = scan_docs(pool, ds, scanned_seq, SNAPSHOT_SCAN_BATCH).await?;
    let Some(last_row) = batch.last() else {
        return Ok(SnapshotPass::default());
    };
    let max_seq = last_row.seq;
    let batch_full = i64::try_from(batch.len()).is_ok_and(|n| n >= SNAPSHOT_SCAN_BATCH);
    let mut seen = HashSet::new();
    let mut doc_ids = Vec::new();
    for row in batch {
        for raw_id in row.doc_ids {
            if seen.insert(raw_id.clone()) {
                doc_ids.push(raw_id);
            }
        }
    }
    let mut pending = Vec::new();
    let mut doc_capped = false;
    for raw_id in &due_documents(pool, ds, &doc_ids, every).await? {
        let (doc_snaps, capped) = compute_doc_snapshots(pool, ds, raw_id, every).await?;
        pending.extend(doc_snaps);
        doc_capped |= capped;
    }
    let advance_to = (!doc_capped).then_some(max_seq);
    let written = persist_batch(pool, ds, &pending, advance_to).await?;
    Ok(SnapshotPass {
        snapshots_written: written,
        has_more: batch_full || doc_capped,
    })
}

async fn compute_doc_snapshots(
    pool: &TrackedPool,
    ds: i32,
    raw_id: &str,
    every: NonZeroU32,
) -> Result<(Vec<NewSnapshot>, bool), StoreError> {
    let doc_id: DocumentId = raw_id
        .parse()
        .map_err(|e| invalid("txn_index.doc_ids", raw_id, e))?;
    let last_snap = latest_snapshot(pool, ds, raw_id).await?;
    let after_seq = last_snap.as_ref().map_or(0, |(seq, _)| *seq);
    let every_usize = usize::try_from(every.get())
        .map_err(|e| invalid("history.snapshot_every", every.get(), e))?;
    let write_limit = i64::from(every.get()).saturating_mul(MAX_SNAPS_PER_DOC_PER_PASS);
    let writes = fetch_doc_writes(pool, ds, doc_id.base(), raw_id, after_seq, write_limit).await?;
    let capped = i64::try_from(writes.len()).is_ok_and(|n| n >= write_limit);
    if writes.len() < every_usize {
        return Ok((Vec::new(), capped));
    }
    let snaps = replay_snapshots(pool, ds, &doc_id, last_snap, &writes, every_usize).await?;
    Ok((snaps, capped))
}

async fn replay_snapshots(
    pool: &TrackedPool,
    ds: i32,
    doc_id: &DocumentId,
    last_snap: Option<(i64, String)>,
    writes: &[DocWrite],
    every: usize,
) -> Result<Vec<NewSnapshot>, StoreError> {
    let mut snaps = Vec::with_capacity(writes.len() / every);
    let doc_id_text = doc_id.to_string();
    let (mut body, start_idx) = initial_state(
        pool,
        ds,
        doc_id,
        &doc_id_text,
        last_snap,
        &writes[0],
        every,
        &mut snaps,
    )
    .await?;
    for (idx, write) in writes.iter().enumerate().skip(start_idx) {
        let patch_val = Value::from_slice(write.apply_json.as_bytes())
            .map_err(|e| invalid("txn_log.effects", &write.txn_id, e))?;
        let effects = |error| StoreError::Effects {
            id: doc_id_text.clone(),
            error,
        };
        let patch = Patch::from_value(&patch_val).map_err(effects)?;
        let rev: Rev = write
            .txn_id
            .parse()
            .map_err(|e| invalid("txn_docs.txn_id", &write.txn_id, e))?;
        body = apply_effect(&body, &patch, &rev).map_err(effects)?;
        if (idx + 1).is_multiple_of(every) {
            snaps.push(NewSnapshot {
                doc_id: doc_id_text.clone(),
                seq: write.seq,
                txn_id: write.txn_id.clone(),
                body: body.to_json_string(),
            });
        }
    }
    Ok(snaps)
}

#[expect(
    clippy::too_many_arguments,
    reason = "private replay initializer avoids an extra wrapper struct"
)]
async fn initial_state(
    pool: &TrackedPool,
    ds: i32,
    doc_id: &DocumentId,
    doc_id_text: &str,
    last_snap: Option<(i64, String)>,
    first: &DocWrite,
    every: usize,
    snaps: &mut Vec<NewSnapshot>,
) -> Result<(Value, usize), StoreError> {
    match last_snap {
        Some((_, snap_body)) => Ok((parse_body(doc_id, &snap_body)?, 0)),
        None if first.prev_rev.is_empty() => Ok((Value::Null, 0)),
        None => {
            let seq = Seq::from(
                u64::try_from(first.seq).map_err(|e| invalid("txn_docs.seq", first.seq, e))?,
            );
            let txn: TransactionId = first
                .txn_id
                .parse()
                .map_err(|e| invalid("txn_docs.txn_id", &first.txn_id, e))?;
            let initial = match document_after(pool, ds, doc_id, seq, &txn).await? {
                Some(body) => body,
                None => Value::Null,
            };
            if every == 1 {
                snaps.push(NewSnapshot {
                    doc_id: doc_id_text.to_owned(),
                    seq: first.seq,
                    txn_id: first.txn_id.clone(),
                    body: initial.to_json_string(),
                });
            }
            Ok((initial, 1))
        }
    }
}

fn parse_body(doc_id: &DocumentId, text: &str) -> Result<Value, StoreError> {
    Value::from_slice(text.as_bytes()).map_err(|e| invalid("history_snapshots.body", doc_id, e))
}
