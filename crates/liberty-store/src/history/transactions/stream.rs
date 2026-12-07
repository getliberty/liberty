//! The read as keyset pages (see the module docs of
//! `history::transactions`): [`TransactionPages`] hands out one page per
//! call, so a caller can hold what it must (a connection slot) per page
//! only; [`TransactionStream`] is the same read as one stream.

use std::num::NonZeroU64;

use futures_util::stream::{self, BoxStream, StreamExt, TryStreamExt};

use super::query::{self, Ids, Window, position};
use super::select::{HistoryTransaction, Selection, StoredTransaction, TransactionsRequest};
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::log::{Seq, log_head};
use crate::pool::TrackedPool;

/// The transactions a read lists, in its order; a failure is its last
/// item.
pub type TransactionStream = BoxStream<'static, Result<HistoryTransaction, StoreError>>;

/// Transactions per page: a page's text is bounded by it.
const PAGE: u64 = 64;

/// One page of a read.
#[derive(Debug)]
pub struct TransactionsPage {
    /// Its transactions, in the read's order.
    pub transactions: Vec<HistoryTransaction>,
    /// The failure that ended the read after them (a stored transaction
    /// that could not be shaped); the read lists nothing more.
    pub failure: Option<StoreError>,
}

/// A history transactions read, page by page. It lists the log as it
/// stood at its first page: the range ends at the log head read then (or
/// at `to`, when that is lower).
pub struct TransactionPages {
    cursor: Cursor,
}

impl std::fmt::Debug for TransactionPages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransactionPages")
            .field("lo", &self.cursor.lo)
            .field("hi", &self.cursor.hi)
            .field("done", &self.cursor.done)
            .finish_non_exhaustive()
    }
}

impl TransactionPages {
    /// The next page; `None` once the read has listed everything. One
    /// selection and one payload statement at most, plus the first page's
    /// log head and rollback batches for body-dependent grants. Each
    /// statement returns its connection to the pool.
    pub async fn next_page(&mut self) -> Result<Option<TransactionsPage>, StoreError> {
        if self.cursor.done {
            return Ok(None);
        }
        self.cursor.next_page().await.map(Some)
    }

    /// The read as one stream: its transactions, then its failure if any.
    pub fn into_stream(self) -> TransactionStream {
        stream::try_unfold(self, |mut pages| async move {
            let page = pages.next_page().await?;
            Ok::<_, StoreError>(page.map(|page| (page, pages)))
        })
        .map_ok(|page| {
            let failure = page.failure.into_iter().map(Err);
            stream::iter(page.transactions.into_iter().map(Ok).chain(failure))
        })
        .try_flatten()
        .boxed()
    }
}

/// The transactions `request` lists in dataset `ds`, as `access` may see
/// them.
pub(crate) fn read_transactions(
    pool: TrackedPool,
    ds: i32,
    access: ReadAccess,
    request: TransactionsRequest,
) -> TransactionPages {
    let ids = request.ids.as_ref().map(|ids| Ids::visible(ids, &access));
    let done = access.allows_nothing() || ids.as_ref().is_some_and(Ids::is_empty);
    let cursor = Cursor {
        pool,
        ds,
        selection: Selection::new(&request, access),
        lo: request.from.map_or(1, Seq::get),
        hi: None,
        left: request.limit.map_or(u64::MAX, NonZeroU64::get),
        done,
        ids,
        request,
    };
    TransactionPages { cursor }
}

/// Where a read stands: the seq range still to list (inclusive; `hi` is
/// fixed by the first page), how many transactions it may still list.
struct Cursor {
    pool: TrackedPool,
    ds: i32,
    request: TransactionsRequest,
    ids: Option<Ids>,
    selection: Selection,
    lo: u64,
    hi: Option<u64>,
    left: u64,
    done: bool,
}

impl Cursor {
    async fn next_page(&mut self) -> Result<TransactionsPage, StoreError> {
        let hi = match self.hi {
            Some(hi) => hi,
            None => self.first_hi().await?,
        };
        self.hi = Some(hi);
        let want = PAGE.min(self.left);
        let seqs = if self.lo > hi {
            Vec::new()
        } else {
            let window = Window {
                lo: self.lo,
                hi,
                want,
            };
            query::select(
                &self.pool,
                self.ds,
                self.ids.as_ref(),
                &self.request,
                &window,
            )
            .await?
        };
        self.done = (seqs.len() as u64) < want;
        match (self.request.reverse, seqs.last()) {
            (false, Some(&last)) => self.lo = position(last)? + 1,
            (true, Some(&last)) => self.hi = Some(position(last)?.saturating_sub(1)),
            (_, None) => {}
        }
        let stored = query::payload(&self.pool, self.ds, &seqs, self.request.mutations).await?;
        let mut page = TransactionsPage {
            transactions: Vec::with_capacity(stored.len()),
            failure: None,
        };
        for stored in stored {
            if self.left == 0 {
                break;
            }
            match self.shape_stored(stored).await {
                Ok(Some(shaped)) => {
                    page.transactions.push(shaped);
                    self.left -= 1;
                }
                Ok(None) => {}
                // What came before it is listed; the failure ends the read.
                Err(error) => {
                    page.failure = Some(error);
                    self.done = true;
                    break;
                }
            }
        }
        self.done |= self.left == 0;
        Ok(page)
    }

    async fn shape_stored(
        &self,
        stored: StoredTransaction,
    ) -> Result<Option<HistoryTransaction>, StoreError> {
        if self.selection.access().needs_body() {
            self.selection
                .shape_with_grant(&self.pool, self.ds, stored)
                .await
        } else {
            self.selection.shape(stored)
        }
    }

    /// The read's last position: the log head now, or `to` when lower, so
    /// nothing sequenced later is listed.
    async fn first_hi(&self) -> Result<u64, StoreError> {
        let head = log_head(&self.pool, self.ds).await?.get();
        Ok(self.request.to.map_or(head, |to| to.get().min(head)))
    }
}
