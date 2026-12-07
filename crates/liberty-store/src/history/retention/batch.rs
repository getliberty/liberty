//! Pure packing of expired log rows into [`HistoryTransaction`] inputs for
//! [`super::super::squash_transactions`] and grouping surviving
//! [`SquashedDocument`]s into replacement `createSquashed` log rows.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use liberty_core::{DocumentId, Timestamp, TransactionId};
use liberty_value::{Object, Value};
use time::OffsetDateTime;

use crate::error::StoreError;
use crate::history::{HistoryDocument, HistoryTransaction, SquashedDocument};
use crate::log::{Seq, effects_by_document, effects_value, invalid};

/// One sequenced transaction loaded from the log for retention squashing.
pub(super) struct RawTxn {
    pub(super) seq: i64,
    pub(super) txn_id: String,
    pub(super) committed_at: OffsetDateTime,
    pub(super) author: Option<String>,
    pub(super) doc_ids: Vec<String>,
    pub(super) mutations: String,
    pub(super) effects: String,
}

/// One replacement `createSquashed` boundary transaction written back into
/// `txn_index`, `txn_log`, and `txn_seq` (trigger populates `txn_docs`).
pub(super) struct SquashedBoundary {
    pub(super) seq: i64,
    pub(super) txn_id: String,
    pub(super) committed_at: OffsetDateTime,
    pub(super) doc_ids: Vec<String>,
    pub(super) prev_revs: Vec<String>,
    pub(super) mutations: String,
    pub(super) effects: String,
}

/// Distinct `(base_id, doc_id)` pairs touched by `txns`, for probing only
/// affected prior squashed rows (`prior_squashed.sql`).
pub(super) fn touched_docs(txns: &[RawTxn]) -> Result<(Vec<String>, Vec<String>), StoreError> {
    let mut seen = HashSet::new();
    let mut bases = Vec::new();
    let mut ids = Vec::new();
    for txn in txns {
        for raw_id in &txn.doc_ids {
            if seen.insert(raw_id.clone()) {
                let parsed: DocumentId = raw_id
                    .parse()
                    .map_err(|e| invalid("txn_index.doc_ids", raw_id, e))?;
                bases.push(parsed.base().to_owned());
                ids.push(raw_id.clone());
            }
        }
    }
    Ok((bases, ids))
}

/// Converts one raw log row into a [`HistoryTransaction`] for squashing.
pub(super) fn to_history_transaction(row: &RawTxn) -> Result<HistoryTransaction, StoreError> {
    let seq = Seq::from(u64::try_from(row.seq).map_err(|e| invalid("txn_seq.seq", row.seq, e))?);
    let txn: TransactionId = row
        .txn_id
        .parse()
        .map_err(|e| invalid("txn_seq.txn_id", &row.txn_id, e))?;
    let committed_at = Timestamp::try_from(row.committed_at)
        .map_err(|e| invalid("txn_index.committed_at", row.committed_at, e))?;
    let effects = effects_by_document(&row.effects)?;
    let mut documents = Vec::with_capacity(row.doc_ids.len());
    for raw_id in &row.doc_ids {
        let effect = effects.get(raw_id.as_str()).ok_or_else(|| {
            invalid(
                "txn_log.effects",
                raw_id,
                "no effects for a written document",
            )
        })?;
        documents.push(HistoryDocument {
            id: raw_id
                .parse()
                .map_err(|e| invalid("txn_index.doc_ids", raw_id, e))?,
            effects: Arc::from(effect.get()),
        });
    }
    Ok(HistoryTransaction {
        seq,
        txn,
        committed_at,
        author: row.author.clone(),
        documents,
        mutations: Some(Arc::from(row.mutations.as_str())),
    })
}

/// Groups surviving [`SquashedDocument`]s by their last squashed `seq` into
/// `createSquashed` boundary transactions, preserving each document's final
/// `txn_id` so live rows and post-retention `prev_rev` chains stay intact.
///
/// Complexity: `O(sum of surviving document bytes + D log D)`.
pub(super) fn build_boundaries(
    squashed: Vec<SquashedDocument>,
) -> Result<Vec<SquashedBoundary>, StoreError> {
    let mut by_seq: BTreeMap<u64, Vec<SquashedDocument>> = BTreeMap::new();
    for doc in squashed {
        by_seq.entry(doc.last_seq.get()).or_default().push(doc);
    }
    let mut out = Vec::with_capacity(by_seq.len());
    for (seq_u64, mut docs) in by_seq {
        docs.sort_by_key(|d| d.id.to_string());
        let seq = i64::try_from(seq_u64).map_err(|e| invalid("txn_seq.seq", seq_u64, e))?;
        let Some(first) = docs.first() else {
            continue;
        };
        let txn_id = first.last_txn.to_string();
        let committed_at = first.last_committed_at.to_offset_date_time();
        let mut doc_ids = Vec::with_capacity(docs.len());
        let mut mutations = Vec::with_capacity(docs.len());
        let mut effects_obj = Object::new();
        for doc in &docs {
            let id_str = doc.id.to_string();
            let effects = effects_value(&Value::Null, &doc.document).map_err(|error| {
                StoreError::Effects {
                    id: id_str.clone(),
                    error,
                }
            })?;
            effects_obj.insert(id_str.as_str(), effects);
            doc_ids.push(id_str);
            mutations.push(doc.to_mutation());
        }
        let prev_revs = vec![String::new(); doc_ids.len()];
        out.push(SquashedBoundary {
            seq,
            txn_id,
            committed_at,
            doc_ids,
            prev_revs,
            mutations: Value::Array(mutations.into()).to_json_string(),
            effects: Value::Object(effects_obj).to_json_string(),
        });
    }
    Ok(out)
}
