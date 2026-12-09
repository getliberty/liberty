//! The backfill of a resumed subscription (W5 brief §4.1): the
//! transactions between the client's last event and the position its live
//! queue starts after, read from the log page by page as the stream is
//! polled (never by the tailer, so a long backfill never stalls live
//! delivery). The client's own transaction continues after its last
//! document, with the counters of the original stream.

use std::sync::Arc;

use liberty_core::DocumentId;
use liberty_store::{DatasetHandle, LogError, Materializer, Seq, Store};

use crate::core::delivery::{Delivery, DeliveryBatch, SubBudget};
use crate::core::matching::Match;
use crate::core::matching::{matches_of, needs_bodies};
use crate::error::{End, InterruptReason};
use crate::event::decoded::{DecodedTxn, decode};
use crate::spec::ListenerSpec;

/// The transactions `(after, through]` for one subscriber.
pub(crate) struct Backfill {
    pub(crate) store: Store,
    pub(crate) ds: DatasetHandle,
    pub(crate) spec: ListenerSpec,
    pub(crate) bodies: Arc<Materializer>,
    pub(crate) after: Seq,
    pub(crate) through: Seq,
    pub(crate) page: u32,
    /// The client's last event: its transaction's position and document.
    pub(crate) resumed: (Seq, DocumentId),
    /// The subscriber's byte budget (shared with its live queue).
    pub(crate) budget: SubBudget,
}

/// A transaction's matches for a subscriber, and the first it has not seen.
type Matched = (Arc<DecodedTxn>, Arc<[Match]>, usize);

impl Backfill {
    /// The next page's deliveries; `None` once the backfill is done.
    pub(crate) async fn next_page(&mut self) -> Result<Option<Vec<Delivery>>, End> {
        if self.after >= self.through {
            return Ok(None);
        }
        let remaining = self.through.get() - self.after.get();
        let limit = if remaining >= u64::from(self.page) {
            self.page
        } else {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "remaining is strictly less than u64::from(self.page), which fits in u32"
            )]
            {
                remaining as u32
            }
        };
        let page = self
            .store
            .follow_log(&self.ds, self.after, limit)
            .await
            .map_err(ended)?;
        if page.is_empty() {
            // The tailer delivered `through`; the log cannot have lost it.
            return Err(End::Interrupted(InterruptReason::LogTruncated {
                through: self.through.get(),
            }));
        }
        let mut deliveries = Vec::with_capacity(page.len());
        for entry in page {
            let seq = entry.seq;
            let matched = self.matched(decode(entry).map_err(End::Halted)?).await?;
            if let Some((txn, matches, from)) = matched {
                // The page holds a share of the subscriber's bytes, as its
                // live queue does: it ends where the budget does.
                match DeliveryBatch::new(&txn, matches, from).take(self.spec.shape, &self.budget) {
                    Ok(delivery) => deliveries.push(delivery),
                    Err(cut) if deliveries.is_empty() => return Err(End::Lagged(cut)),
                    Err(cut) => {
                        tracing::debug!(?cut, "a resume page ends at the byte budget");
                        break;
                    }
                }
            }
            self.after = seq;
        }
        Ok(Some(deliveries))
    }

    /// The matches of `txn` for this subscriber, from the first it has not
    /// seen; `None` when it has none left.
    async fn matched(&self, txn: DecodedTxn) -> Result<Option<Matched>, End> {
        if needs_bodies(&self.spec.filter, &self.spec.visible) || self.spec.shape.needs_bodies() {
            // Replay tests every change in matches_of, without the live group index.
            self.bodies.fill(&txn, |_| true).await.map_err(ended)?;
        }
        let matches =
            matches_of(&self.spec.filter, &self.spec.visible, &txn).map_err(End::Filter)?;
        let (seq, document) = &self.resumed;
        let from = if txn.seq == *seq {
            // Documents are in id order: continue after the last one seen.
            let seen = document.to_string();
            matches
                .iter()
                .position(|found| *txn.docs[found.index].id_text > *seen)
                .unwrap_or(matches.len())
        } else {
            0
        };
        Ok((from < matches.len()).then(|| (Arc::new(txn), matches.into(), from)))
    }
}

/// How a resume that could not read the log ends: reset when history
/// retention pruned the stretch under it, halted at a corrupt log, or
/// interrupted (the client resumes again) on a failed read.
fn ended(error: LogError) -> End {
    match error {
        LogError::Pruned { after, through } => End::Reset { after, through },
        LogError::Corrupt(reason) => End::Halted(reason),
        LogError::Transient(error) => End::Interrupted(InterruptReason::from(error)),
    }
}
