//! Atomic `txn_log`, `txn_index`, and `txn_pending` recording helper for live
//! mirror transaction commits.

use liberty_core::TransactionId;
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::MIRROR_AUTHOR;
use crate::error::StoreError;

pub(crate) struct TxnLogEntry<'a> {
    pub(crate) ds_id: i32,
    pub(crate) txn_id: &'a TransactionId,
    pub(crate) at: OffsetDateTime,
    pub(crate) ids: &'a [String],
    pub(crate) prev_revs: &'a [String],
    pub(crate) mutations: &'a str,
    pub(crate) effects: &'a str,
}

pub(crate) async fn record_txn_log(
    tx: &mut PgConnection,
    entry: TxnLogEntry<'_>,
) -> Result<(), StoreError> {
    sqlx::query!(
        "INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
         VALUES ($1, $2, $3, $4, $5, $6)",
        entry.ds_id,
        entry.txn_id.as_str(),
        entry.at,
        MIRROR_AUTHOR,
        entry.mutations,
        entry.effects,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "WITH lsn AS (SELECT pg_current_wal_insert_lsn() AS hint),
         indexed AS (
           INSERT INTO public.txn_index
             (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
           SELECT $1, $2, $3, hint, $4, $5 FROM lsn
         )
         INSERT INTO public.txn_pending (dataset_id, hint_lsn, txn_id)
         SELECT $1, hint, $2 FROM lsn",
        entry.ds_id,
        entry.txn_id.as_str(),
        entry.at,
        entry.ids,
        entry.prev_revs,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}
