//! A document as one sequenced transaction left it (the listener's
//! document cache misses here, W5 brief §2.2; history reads `documents_at`):
//! starts from the nearest periodic snapshot at or above `seq` when one exists
//! (`history_snapshots`, migration 0073), else the current row, and rolls back
//! through the `revert` effects of every later transaction in `[seq, start]`,
//! newest first in log order, read in one statement (`document_after.sql`), so
//! one snapshot. Log order, not the `_rev` chain: a delete and re-create
//! starts a new chain (a created document has no previous revision), so
//! following `prev_rev` would stop there.
//!
//! Complexity: `O(log S)` PK probe for the nearest snapshot + `O(min(later
//! writes, snapshot_every))` rows read (`txn_docs_doc_seq` range) and as many
//! mendoza patches applied, each `O(body)` (0 log reads and 0 patches on an
//! exact snapshot hit). If any walk starts from the current row, discover
//! pending transactions once per batch. For B requested IDs and D document
//! IDs across pending transactions, overlap and membership checks take
//! O(B × D) comparisons. PostgreSQL materializes matching metadata only.

use futures_util::TryStreamExt as _;
use liberty_core::{DocumentId, Rev, TransactionId};
use liberty_mendoza::Patch;
use liberty_value::Value;

use crate::error::StoreError;
use crate::log::{Seq, apply_effect};

/// The body `txn` (at `seq`) wrote for document `id` of dataset `ds`;
/// `None` when it deleted the document. A log that does not agree with
/// the starting row (snapshot or current) is [`StoreError::InvalidStoredValue`]
/// (deterministic: reading again gives the same answer).
pub(crate) async fn document_after<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    ds: i32,
    id: &DocumentId,
    seq: Seq,
    txn: &TransactionId,
) -> Result<Option<Value>, StoreError> {
    documents_after(executor, ds, &[id], seq, txn)
        .await?
        .pop()
        .ok_or(StoreError::Invariant(
            "a single document read has one result",
        ))
}

/// Each requested id is an independent walk, in request order. Keep only
/// one document's rollback chain in memory alongside the required outputs.
pub(crate) async fn documents_after<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    ds: i32,
    ids: &[&DocumentId],
    seq: Seq,
    txn: &TransactionId,
) -> Result<Vec<Option<Value>>, StoreError> {
    let Some(first) = ids.first() else {
        return Ok(Vec::new());
    };
    let after = i64::try_from(seq.get()).map_err(|error| broken(first, &error.to_string()))?;
    let texts = ids.iter().map(ToString::to_string).collect::<Vec<_>>();
    let mut rows =
        sqlx::query_file!("src/log/bodies/document_after.sql", ds, &texts, after).fetch(executor);
    let mut next = rows.try_next().await?;
    let mut result = Vec::with_capacity(ids.len());
    for (index, id) in ids.iter().enumerate() {
        let mut walk = Walk::default();
        while let Some(row) = next.take_if(|row| usize::try_from(row.ord) == Ok(index + 1)) {
            match (row.part, row.seq) {
                (0, s) if s > 0 => walk.snapshot = Some((s, row.txn_id, row.text)),
                (0, _) => walk.current = Some((row.txn_id, row.text)),
                _ => walk.later.push((row.txn_id, row.text)),
            }
            next = rows.try_next().await?;
        }
        // An absent id has an empty walk, so fails the same target check.
        result.push(walk.finish(id, txn, after)?);
    }
    if next.is_some() {
        return Err(StoreError::Invariant("unexpected document walk ordinal"));
    }
    Ok(result)
}

#[derive(Default)]
struct Walk {
    snapshot: Option<(i64, String, String)>,
    current: Option<(String, String)>,
    later: Vec<(String, String)>,
}

impl Walk {
    fn finish(
        self,
        id: &DocumentId,
        txn: &TransactionId,
        after: i64,
    ) -> Result<Option<Value>, StoreError> {
        let Self {
            snapshot,
            current,
            later,
        } = self;
        if let Some((snap_seq, snap_txn, snap_body)) = snapshot {
            if snap_seq == after {
                if snap_txn != txn.as_str() {
                    return Err(broken(id, "snapshot txn_id does not match target"));
                }
                return Ok(match parse(id, "history_snapshots.body", &snap_body)? {
                    Value::Null => None,
                    body => Some(body),
                });
            }
            return roll_back(
                id,
                txn.as_str(),
                Some((snap_txn, snap_body)),
                "history_snapshots.body",
                &later,
            );
        }
        roll_back(id, txn.as_str(), current, "documents.body", &later)
    }
}

/// From the starting state (`start`, either a periodic snapshot or the current
/// row) back to `target`: `later` is oldest first and starts with `target`;
/// the newest of it wrote `start` (or deleted the document when `start` is
/// `None`).
fn roll_back(
    id: &DocumentId,
    target: &str,
    start: Option<(String, String)>,
    start_column: &'static str,
    later: &[(String, String)],
) -> Result<Option<Value>, StoreError> {
    let Some(((first, _), newer)) = later.split_first() else {
        return Err(broken(id, "the transaction did not write the document"));
    };
    if first != target {
        return Err(broken(id, "the transaction did not write the document"));
    }
    let newest = later.last().map(|(txn, _)| txn.as_str());
    let mut body = match start {
        Some((rev, text)) if Some(rev.as_str()) == newest => parse(id, start_column, &text)?,
        Some(_) => return Err(broken(id, "the current row is not the newest write")),
        None => Value::Null,
    };
    // Reverting a write leads to the revision of the write before it.
    for ((earlier, _), (_, revert)) in later.iter().zip(newer).rev() {
        let effects = |error| StoreError::Effects {
            id: id.to_string(),
            error,
        };
        let patch = Patch::from_value(&parse(id, "txn_log.effects", revert)?).map_err(effects)?;
        let rev: Rev = earlier
            .parse()
            .map_err(|error: liberty_core::RevisionError| broken(id, &error.to_string()))?;
        body = apply_effect(&body, &patch, &rev).map_err(effects)?;
    }
    Ok(match body {
        Value::Null => None,
        body => Some(body),
    })
}

fn parse(id: &DocumentId, column: &'static str, text: &str) -> Result<Value, StoreError> {
    Value::from_slice(text.as_bytes()).map_err(|error| StoreError::InvalidStoredValue {
        column,
        value: id.to_string(),
        reason: error.to_string(),
    })
}

fn broken(id: &DocumentId, reason: &str) -> StoreError {
    StoreError::InvalidStoredValue {
        column: "txn_log",
        value: id.to_string(),
        reason: reason.to_owned(),
    }
}
