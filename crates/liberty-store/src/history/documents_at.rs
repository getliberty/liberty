//! Documents at a point in their history
//! (`/data/history/{ds}/documents/{ids}`): each id
//! as the last sequenced transaction at or before the point (a revision's
//! log position, a commit time, or `lastRevision` for live/deleted ids) left
//! it, rolled back from the nearest periodic snapshot or current row through
//! the log (`log::document_after`).
//!
//! Complexity:
//! - Probe: `O(ids · log W)` index-only probes (`txn_docs_doc_seq` /
//!   `txn_docs_doc_time`, migration 0072).
//! - Materialisation: `O(body)` direct parse for live `lastRevision` without
//!   pending writes; otherwise `O(log S + min(later writes, snapshot_every) ·
//!   body)` via `log::document_after` (`history_snapshots`, migration 0073).

use std::collections::HashSet;

use liberty_core::{DocumentId, TransactionId};
use liberty_value::Value;

use super::HistoryPoint;
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::log::{Seq, document_after, invalid, seq_of};
use crate::pool::TrackedPool;

struct LastWrite {
    id: String,
    seq: i64,
    txn_id: String,
}

struct LastRevisionProbe {
    id: String,
    cur_rev: Option<String>,
    cur_body: Option<String>,
    newest: (i64, String),
    previous: Option<(i64, String)>,
}

/// The documents of `ids` in dataset `ds` at `point`, in request order,
/// each once: those `access` may read that existed then. An unknown, not
/// yet sequenced, or retention-pruned revision finds none (history lists
/// the sequenced log only).
pub(crate) async fn documents_at(
    pool: &TrackedPool,
    ds: i32,
    access: ReadAccess,
    ids: &[DocumentId],
    point: &HistoryPoint,
) -> Result<Vec<Value>, StoreError> {
    let mut seen = HashSet::new();
    let (bases, texts): (Vec<String>, Vec<String>) = ids
        .iter()
        .map(|id| (id.base().to_owned(), id.to_string()))
        .filter(|(_, text)| access.may_allow_id(text) && seen.insert(text.clone()))
        .unzip();
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    if matches!(point, HistoryPoint::LastRevision) {
        return last_revisions(pool, ds, &access, &bases, &texts).await;
    }
    let writes = probe(pool, ds, &bases, &texts, point).await?;
    let mut documents = Vec::with_capacity(writes.len());
    for write in writes {
        let (id, seq, txn) = parse_write(&write.id, write.seq, &write.txn_id)?;
        if let Some(body) = document_after(pool, ds, &id, seq, &txn).await?
            && access.allows_stored_value(&write.id, &body)?
        {
            documents.push(body);
        }
    }
    Ok(documents)
}

/// Resolves `HistoryPoint::LastRevision` for each id in `O(ids · log W)` index
/// probes plus a bounded rollback when a document is deleted or has pending
/// unsequenced writes.
async fn last_revisions(
    pool: &TrackedPool,
    ds: i32,
    access: &ReadAccess,
    bases: &[String],
    texts: &[String],
) -> Result<Vec<Value>, StoreError> {
    let rows = sqlx::query_file!("src/history/last_revision.sql", ds, bases, texts)
        .fetch_all(pool)
        .await?;
    let mut probes: Vec<LastRevisionProbe> = Vec::with_capacity(texts.len());
    let mut last_ord: Option<i64> = None;
    for row in rows {
        if last_ord == Some(row.ord) {
            if let Some(entry) = probes.last_mut()
                && entry.previous.is_none()
            {
                entry.previous = Some((row.seq, row.txn_id));
            }
            continue;
        }
        last_ord = Some(row.ord);
        probes.push(LastRevisionProbe {
            id: row.id,
            cur_rev: row.cur_rev,
            cur_body: row.cur_body,
            newest: (row.seq, row.txn_id),
            previous: None,
        });
    }
    let mut documents = Vec::with_capacity(probes.len());
    for entry in probes {
        let id = entry.id.clone();
        if let Some(body) = resolve_last_revision(pool, ds, entry).await?
            && access.allows_stored_value(&id, &body)?
        {
            documents.push(body);
        }
    }
    Ok(documents)
}

async fn resolve_last_revision(
    pool: &TrackedPool,
    ds: i32,
    entry: LastRevisionProbe,
) -> Result<Option<Value>, StoreError> {
    let (newest_seq, newest_txn_str) = entry.newest;
    if entry.cur_rev.as_deref() == Some(newest_txn_str.as_str())
        && let Some(body_text) = entry.cur_body
    {
        return Value::from_slice(body_text.as_bytes())
            .map(Some)
            .map_err(|e| invalid("documents.body", &entry.id, e));
    }
    let (id, seq, txn) = parse_write(&entry.id, newest_seq, &newest_txn_str)?;
    if let Some(body) = document_after(pool, ds, &id, seq, &txn).await? {
        return Ok(Some(body));
    }
    let Some((prev_seq, prev_txn_str)) = entry.previous else {
        return Ok(None);
    };
    let (_, prev_seq, prev_txn) = parse_write(&entry.id, prev_seq, &prev_txn_str)?;
    document_after(pool, ds, &id, prev_seq, &prev_txn).await
}

fn parse_write(
    id: &str,
    seq: i64,
    txn_id: &str,
) -> Result<(DocumentId, Seq, TransactionId), StoreError> {
    let doc_id: DocumentId = id.parse().map_err(|e| invalid("txn_docs.doc_id", id, e))?;
    let seq = Seq::from(u64::try_from(seq).map_err(|e| invalid("txn_docs.seq", seq, e))?);
    let txn: TransactionId = txn_id
        .parse()
        .map_err(|e| invalid("txn_docs.txn_id", txn_id, e))?;
    Ok((doc_id, seq, txn))
}

/// Resolves each id's last write at or before `point` in O(ids · log W) index
/// probes.
async fn probe(
    pool: &TrackedPool,
    ds: i32,
    bases: &[String],
    texts: &[String],
    point: &HistoryPoint,
) -> Result<Vec<LastWrite>, StoreError> {
    match point {
        HistoryPoint::Revision(rev) => {
            let Some(at) = seq_of(pool, ds, rev.transaction()).await? else {
                return Ok(Vec::new());
            };
            let at = i64::try_from(at.get()).map_err(|e| invalid("txn_seq.seq", at.get(), e))?;
            Ok(sqlx::query_file_as!(
                LastWrite,
                "src/history/last_writes.sql",
                ds,
                bases,
                texts,
                at
            )
            .fetch_all(pool)
            .await?)
        }
        HistoryPoint::Time(time) => {
            let until = time.to_offset_date_time();
            Ok(sqlx::query_file_as!(
                LastWrite,
                "src/history/last_writes_time.sql",
                ds,
                texts,
                until
            )
            .fetch_all(pool)
            .await?)
        }
        HistoryPoint::LastRevision => Ok(Vec::new()),
    }
}
