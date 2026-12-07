//! Bounded batch fetching and grant-checked decoding of release version
//! create/delete rows (`versions.sql`).

use std::collections::HashSet;

use liberty_core::{DocumentId, Rev, Timestamp, TransactionId};
use liberty_value::Value;

use super::super::family::decode_txn_stamp;
use super::super::release::apply_patch_json;
use super::model::{ReleaseActivityEvent, ReleaseActivityKind};
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::log::{Seq, invalid};
use crate::pool::TrackedPool;

pub(super) struct VersionRow {
    pub(super) seq: Seq,
    pub(super) txn: TransactionId,
    pub(super) committed_at: Timestamp,
    pub(super) author: Option<String>,
    pub(super) doc_id: String,
    pub(super) prev_rev: String,
    pub(super) effect_patch: String,
}

pub(super) struct SuppressedSeqs {
    pub(super) adds: HashSet<Seq>,
    pub(super) discards: HashSet<Seq>,
}

pub(super) async fn fetch_version_batch(
    pool: &TrackedPool,
    ds: i32,
    (prefix_lo, prefix_hi): (&str, &str),
    (cursor_seq, cursor_doc_id): (u64, &str),
    limit: usize,
) -> Result<Vec<VersionRow>, StoreError> {
    let seq_i64 = i64::try_from(cursor_seq).map_err(|e| invalid("txn_docs.seq", cursor_seq, e))?;
    let limit_i64 = i64::try_from(limit).map_err(|e| invalid("release_events.batch", limit, e))?;
    let rows = sqlx::query_file!(
        "src/history/events/release_activity/versions.sql",
        ds,
        prefix_lo,
        prefix_hi,
        seq_i64,
        cursor_doc_id,
        limit_i64,
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            let effect_patch = row.effect_patch.ok_or_else(|| {
                invalid(
                    "txn_log.effects",
                    &row.doc_id,
                    "no effect patch for release version write",
                )
            })?;
            let (seq, txn, committed_at) =
                decode_txn_stamp(row.seq, &row.txn_id, row.committed_at)?;
            Ok(VersionRow {
                seq,
                txn,
                committed_at,
                author: row.author,
                doc_id: row.doc_id,
                prev_rev: row.prev_rev,
                effect_patch,
            })
        })
        .collect()
}

pub(super) fn decode_version_row(
    row: VersionRow,
    access: &ReadAccess,
    suppressed: &SuppressedSeqs,
) -> Result<Option<ReleaseActivityEvent>, StoreError> {
    let is_add = row.prev_rev.is_empty();
    if (is_add && suppressed.adds.contains(&row.seq))
        || (!is_add && suppressed.discards.contains(&row.seq))
        || !access.may_allow_id(&row.doc_id)
    {
        return Ok(None);
    }
    let version_id: DocumentId = row
        .doc_id
        .parse()
        .map_err(|e| invalid("txn_docs.doc_id", &row.doc_id, e))?;
    let rev = if is_add {
        Rev::from(row.txn.clone())
    } else {
        row.prev_rev
            .parse::<Rev>()
            .map_err(|e| invalid("txn_docs.prev_rev", &row.prev_rev, e))?
    };
    let doc = apply_patch_json(&row.doc_id, &Value::Null, &row.effect_patch, &rev)?;
    if !access.allows_stored_value(&row.doc_id, &doc)? {
        return Ok(None);
    }
    let document_type = doc
        .get("_type")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("txn_log.effects", &row.doc_id, "version doc has no _type"))?
        .to_owned();
    let document_id = version_id.published();
    let kind = if is_add {
        ReleaseActivityKind::AddDocument {
            document_id,
            document_type,
            version_id,
        }
    } else {
        ReleaseActivityKind::DiscardDocument {
            document_id,
            document_type,
            version_id,
            version_revision: rev,
        }
    };
    Ok(Some(ReleaseActivityEvent {
        seq: row.seq,
        txn: row.txn,
        committed_at: row.committed_at,
        author: row.author,
        cursor_doc_id: row.doc_id,
        kind,
    }))
}
