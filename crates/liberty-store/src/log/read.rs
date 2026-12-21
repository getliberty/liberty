//! Reads of the sequenced log (W4 brief §2.6): `log_since` for the
//! listener's tailer, `seq_of` to resume from a transaction id. The stored
//! mutations and effects are sliced per document without parsing a value:
//! `serde_json` borrows the raw text of each part.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use liberty_core::{Timestamp, TransactionId};
use serde::Deserialize;
use serde_json::value::RawValue;

use crate::error::StoreError;
use crate::log::{LogDocument, LogEntry, LogRead, Seq};
use crate::pool::TrackedPool;

/// At most `limit` sequenced transactions of dataset `ds` after `after`,
/// and at most `bytes` stored bytes of them but always the first, in seq
/// order: one statement, O(rows + stored text returned).
pub(crate) async fn log_page(
    pool: &TrackedPool,
    ds: i32,
    after: Seq,
    limit: u32,
    bytes: i64,
) -> Result<LogRead, StoreError> {
    let after =
        i64::try_from(after.get()).map_err(|error| invalid("txn_seq.seq", after.get(), error))?;
    let rows = sqlx::query_file!("src/log/since.sql", ds, after, i64::from(limit), bytes)
        .fetch_all(pool)
        .await?;
    let readable = rows.first().map_or(0, |row| row.readable);
    let cut = i64::try_from(rows.len()).is_ok_and(|kept| kept < readable);
    let more = cut || readable >= i64::from(limit);
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        let seq = u64::try_from(row.seq).map_err(|error| invalid("txn_seq.seq", row.seq, error))?;
        let txn: TransactionId = row
            .txn_id
            .parse()
            .map_err(|error| invalid("txn_seq.txn_id", &row.txn_id, error))?;
        let committed_at = Timestamp::try_from(row.committed_at)
            .map_err(|error| invalid("txn_log.committed_at", row.committed_at, error))?;
        entries.push(LogEntry {
            seq: Seq::from(seq),
            txn,
            committed_at,
            author: row.author,
            documents: documents(&row.doc_ids, &row.prev_revs, &row.mutations, &row.effects)?,
        });
    }
    Ok(LogRead { entries, more })
}

/// The position of transaction `txn` in dataset `ds`'s durable, unpruned
/// log; `None` while it is pending, not yet flushed to disk, absent, or
/// pruned by retention (so both `HistoryPoint::Revision` and listener
/// resume treat un-durable or pruned transactions as absent / restart).
/// One unique-index probe.
pub(crate) async fn seq_of(
    pool: &TrackedPool,
    ds: i32,
    txn: &TransactionId,
) -> Result<Option<Seq>, StoreError> {
    let seq = sqlx::query_scalar!(
        "SELECT s.seq
           FROM public.txn_seq s
           LEFT JOIN public.history_retention r ON r.dataset_id = s.dataset_id
          WHERE s.dataset_id = $1
            AND s.txn_id = $2
            AND s.seq > coalesce(r.pruned_through_seq, 0)
            AND s.seq <= (SELECT liberty_write.durable_seq_ceiling($1))",
        ds,
        txn.as_str()
    )
    .fetch_optional(pool)
    .await?;
    seq.map(|seq| {
        u64::try_from(seq)
            .map(Seq::from)
            .map_err(|error| invalid("txn_seq.seq", seq, error))
    })
    .transpose()
}

/// The newest durable position of dataset `ds`'s log ([`Seq::ORIGIN`] when
/// empty and never pruned): one backward primary-key probe bounded by the
/// durable-read ceiling, floored by the retention watermark.
pub(crate) async fn log_head(pool: &TrackedPool, ds: i32) -> Result<Seq, StoreError> {
    let head = sqlx::query_scalar!(
        r#"SELECT GREATEST(
             coalesce((SELECT max(seq)
                         FROM public.txn_seq
                        WHERE dataset_id = $1
                          AND seq <= (SELECT liberty_write.durable_seq_ceiling($1))), 0),
             coalesce((SELECT pruned_through_seq FROM public.history_retention WHERE dataset_id = $1), 0)
           ) AS "head!""#,
        ds
    )
    .fetch_one(pool)
    .await?;
    u64::try_from(head)
        .map(Seq::from)
        .map_err(|error| invalid("txn_seq.seq", head, error))
}

/// The documents of one transaction, each with its slices of the stored
/// mutations and effects.
fn documents(
    ids: &[String],
    prev_revs: &[String],
    mutations: &str,
    effects: &str,
) -> Result<Vec<LogDocument>, StoreError> {
    let mut effects = effects_by_document(effects)?;
    let mut mutations = mutations_by_document(mutations)?;
    ids.iter()
        .zip(prev_revs)
        .map(|(id, prev)| {
            let effect = effects.remove(id.as_str()).ok_or_else(|| {
                invalid("txn_log.effects", id, "no effects for a written document")
            })?;
            let previous_rev = match prev.as_str() {
                "" => None,
                rev => Some(
                    rev.parse()
                        .map_err(|error| invalid("txn_index.prev_revs", rev, error))?,
                ),
            };
            Ok(LogDocument {
                id: id
                    .parse()
                    .map_err(|error| invalid("txn_index.doc_ids", id, error))?,
                previous_rev,
                mutations: mutations
                    .remove(id.as_str())
                    .map_or_else(|| Arc::from("[]"), |parts| joined(&parts)),
                effects: Arc::from(effect.get()),
            })
        })
        .collect()
}

/// The stored effects (`txn_log.effects`) sliced per document id, values
/// not parsed: O(text).
pub(crate) fn effects_by_document(
    text: &str,
) -> Result<HashMap<Cow<'_, str>, &RawValue>, StoreError> {
    serde_json::from_str(text).map_err(|error| invalid("txn_log.effects", text, error))
}

/// The document an executed mutation names: `_id` of a create's
/// document, `id` of a delete or patch (`write::plan::executed`), or
/// `document._id` of a history-only `createSquashed` mutation.
#[derive(Deserialize)]
struct Named<'a> {
    #[serde(borrow, rename = "_id")]
    document_id: Option<Cow<'a, str>>,
    #[serde(borrow)]
    id: Option<Cow<'a, str>>,
    #[serde(borrow)]
    document: Option<NestedId<'a>>,
}

#[derive(Deserialize)]
struct NestedId<'a> {
    #[serde(borrow, rename = "_id")]
    document_id: Option<Cow<'a, str>>,
}

impl<'a> Named<'a> {
    fn doc_id(self) -> Option<Cow<'a, str>> {
        self.document_id
            .or(self.id)
            .or_else(|| self.document.and_then(|d| d.document_id))
    }
}

/// The stored mutations grouped by the document each names, in order:
/// O(text), values not parsed past each mutation's id. Unverified whether
/// a listener event carries only its document's mutations or the whole
/// transaction's (OQ-12); this function is the one place that decides.
fn mutations_by_document(text: &str) -> Result<HashMap<Cow<'_, str>, Vec<&RawValue>>, StoreError> {
    let all: Vec<&RawValue> =
        serde_json::from_str(text).map_err(|error| invalid("txn_log.mutations", text, error))?;
    let mut grouped: HashMap<Cow<'_, str>, Vec<&RawValue>> = HashMap::new();
    for mutation in all {
        let one: HashMap<&str, Named<'_>> = serde_json::from_str(mutation.get())
            .map_err(|error| invalid("txn_log.mutations", mutation.get(), error))?;
        for named in one.into_values() {
            if let Some(id) = named.doc_id() {
                grouped.entry(id).or_default().push(mutation);
            }
        }
    }
    Ok(grouped)
}

/// The stored mutations that name a document `keep` accepts, in their
/// order, as one JSON array's text: O(text), values not parsed past each
/// mutation's id.
pub(crate) fn mutations_naming(
    text: &str,
    keep: impl Fn(&str) -> bool,
) -> Result<Arc<str>, StoreError> {
    let all: Vec<&RawValue> =
        serde_json::from_str(text).map_err(|error| invalid("txn_log.mutations", text, error))?;
    let mut kept = Vec::with_capacity(all.len());
    for mutation in all {
        let one: HashMap<&str, Named<'_>> = serde_json::from_str(mutation.get())
            .map_err(|error| invalid("txn_log.mutations", mutation.get(), error))?;
        if one
            .into_values()
            .filter_map(Named::doc_id)
            .any(|id| keep(&id))
        {
            kept.push(mutation);
        }
    }
    Ok(joined(&kept))
}

/// `parts` as one JSON array's text.
fn joined(parts: &[&RawValue]) -> Arc<str> {
    let mut text = String::from("[");
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        text.push_str(part.get());
    }
    text.push(']');
    Arc::from(text)
}

pub(crate) fn invalid(
    column: &'static str,
    value: impl std::fmt::Debug,
    reason: impl std::fmt::Display,
) -> StoreError {
    StoreError::InvalidStoredValue {
        column,
        value: format!("{value:?}"),
        reason: reason.to_string(),
    }
}
