//! The two statements of a page: which log positions it lists
//! (`ids_*.sql` over the families' `txn_docs` ranges, `all_*.sql` over the
//! `txn_seq` range; index range scans, O(page)) and their stored text
//! (`payload.sql`, O(page · stored text)).

use liberty_core::{DocumentId, Timestamp};
use time::OffsetDateTime;

use super::select::{StoredTransaction, TransactionsRequest};
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::log::{Seq, invalid};
use crate::pool::TrackedPool;

/// The requested ids a caller may read, with their published ids.
pub(super) struct Ids {
    bases: Vec<String>,
    ids: Vec<String>,
}

impl Ids {
    pub(super) fn visible(ids: &[DocumentId], access: &ReadAccess) -> Self {
        let (bases, ids) = ids
            .iter()
            .filter_map(|id| {
                let text = id.to_string();
                access
                    .may_allow_id(&text)
                    .then(|| (id.base().to_owned(), text))
            })
            .unzip();
        Self { bases, ids }
    }

    /// Whether the caller may read none of the requested ids.
    pub(super) fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
}

/// One page's selection: `want` log positions within `lo..=hi`.
pub(super) struct Window {
    pub(super) lo: u64,
    pub(super) hi: u64,
    pub(super) want: u64,
}

/// The request's filters as statement parameters.
struct Filters<'r> {
    lo: i64,
    hi: i64,
    want: i64,
    from: Option<OffsetDateTime>,
    to: Option<OffsetDateTime>,
    authors: Option<&'r [String]>,
}

/// The log positions of `window`, in the request's order.
pub(super) async fn select(
    pool: &TrackedPool,
    ds: i32,
    ids: Option<&Ids>,
    request: &TransactionsRequest,
    window: &Window,
) -> Result<Vec<i64>, StoreError> {
    let filters = Filters {
        lo: signed(window.lo)?,
        hi: signed(window.hi)?,
        want: signed(window.want)?,
        from: request.from_time.map(Timestamp::to_offset_date_time),
        to: request.to_time.map(Timestamp::to_offset_date_time),
        authors: request.authors.as_deref(),
    };
    match ids {
        Some(ids) => select_ids(pool, ds, ids, request.reverse, &filters).await,
        None => select_all(pool, ds, request.reverse, &filters).await,
    }
}

async fn select_ids(
    pool: &TrackedPool,
    ds: i32,
    ids: &Ids,
    reverse: bool,
    f: &Filters<'_>,
) -> Result<Vec<i64>, StoreError> {
    let (bases, ids) = (&ids.bases, &ids.ids);
    let rows = if reverse {
        sqlx::query_file_scalar!(
            "src/history/transactions/ids_reverse.sql",
            ds,
            bases,
            ids,
            f.lo,
            f.hi,
            f.from,
            f.to,
            f.authors,
            f.want
        )
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_file_scalar!(
            "src/history/transactions/ids_forward.sql",
            ds,
            bases,
            ids,
            f.lo,
            f.hi,
            f.from,
            f.to,
            f.authors,
            f.want
        )
        .fetch_all(pool)
        .await?
    };
    Ok(rows)
}

async fn select_all(
    pool: &TrackedPool,
    ds: i32,
    reverse: bool,
    f: &Filters<'_>,
) -> Result<Vec<i64>, StoreError> {
    let rows = if reverse {
        sqlx::query_file_scalar!(
            "src/history/transactions/all_reverse.sql",
            ds,
            f.lo,
            f.hi,
            f.from,
            f.to,
            f.authors,
            f.want
        )
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_file_scalar!(
            "src/history/transactions/all_forward.sql",
            ds,
            f.lo,
            f.hi,
            f.from,
            f.to,
            f.authors,
            f.want
        )
        .fetch_all(pool)
        .await?
    };
    Ok(rows)
}

/// The stored transactions at `seqs`, in that order; their mutations only
/// when `mutations`.
pub(super) async fn payload(
    pool: &TrackedPool,
    ds: i32,
    seqs: &[i64],
    mutations: bool,
) -> Result<Vec<StoredTransaction>, StoreError> {
    if seqs.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query_file!("src/history/transactions/payload.sql", ds, seqs, mutations)
        .fetch_all(pool)
        .await?;
    // The join drops a sequenced transaction whose index or log row is
    // gone; that is a broken log, never a shorter answer.
    if rows.len() != seqs.len() {
        return Err(invalid(
            "txn_log",
            seqs,
            format!(
                "{} of {} sequenced transactions have no log row",
                seqs.len() - rows.len(),
                seqs.len()
            ),
        ));
    }
    rows.into_iter()
        .map(|row| {
            Ok(StoredTransaction {
                seq: Seq::from(position(row.seq)?),
                txn: row
                    .txn_id
                    .parse()
                    .map_err(|e| invalid("txn_seq.txn_id", &row.txn_id, e))?,
                committed_at: timestamp(row.committed_at)?,
                author: row.author,
                doc_ids: row.doc_ids,
                effects: row.effects,
                mutations: row.mutations,
            })
        })
        .collect()
}

/// A stored log position.
pub(super) fn position(seq: i64) -> Result<u64, StoreError> {
    u64::try_from(seq).map_err(|e| invalid("txn_seq.seq", seq, e))
}

fn signed(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|e| invalid("txn_seq.seq", value, e))
}

fn timestamp(at: OffsetDateTime) -> Result<Timestamp, StoreError> {
    Timestamp::try_from(at).map_err(|e| invalid("txn_index.committed_at", at, e))
}
