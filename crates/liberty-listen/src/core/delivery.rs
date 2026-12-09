//! What a subscriber's queue holds: one [`Delivery`] per matched
//! transaction (never part of one), holding a share of the subscriber's
//! and the node's byte budgets until it is written or dropped
//! ([`SubBudget`]). Taking a share never waits: a subscriber without room
//! is cut off.

use std::sync::Arc;

use liberty_core::ListenLimits;
use smallvec::SmallVec;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};

use crate::core::matching::Match;
use crate::error::CutOff;
use crate::event::decoded::DecodedTxn;
use crate::event::encode::EventSpec;
use crate::spec::EventShape;

/// One matched transaction for one subscriber.
#[derive(Debug)]
pub(crate) struct Delivery {
    pub(crate) txn: Arc<DecodedTxn>,
    /// Every event of the transaction for this listener (the counters
    /// count them all).
    pub(crate) matches: Arc<[Match]>,
    /// The first of `matches` to send (resuming inside a transaction).
    pub(crate) from: usize,
    /// Released when the delivery is dropped.
    pub(crate) _bytes: Option<BytePermit>,
}

/// A share of a subscriber's and the node's queue bytes.
#[derive(Debug)]
pub(crate) struct BytePermit {
    _own: OwnedSemaphorePermit,
    _node: OwnedSemaphorePermit,
}

/// The node's bytes queued for all subscribers
/// (`ListenLimits::listen_buffer_total_bytes`).
#[derive(Debug, Clone)]
pub(crate) struct NodeBudget {
    pool: Arc<Semaphore>,
    size: u32,
    per_subscriber: u32,
}

impl NodeBudget {
    pub(crate) fn new(limits: &ListenLimits) -> Self {
        let size = limits.listen_buffer_total_bytes;
        Self {
            pool: Arc::new(Semaphore::new(size as usize)),
            size,
            per_subscriber: limits.listener_queue_bytes,
        }
    }

    /// A new subscriber's budget.
    pub(crate) fn subscriber(&self) -> SubBudget {
        SubBudget {
            own: Arc::new(Semaphore::new(self.per_subscriber as usize)),
            node: self.clone(),
        }
    }
}

/// One group's matches of a single transaction, or the remaining suffix
/// of a resume. Keep estimates local to this exact set of grant boundaries.
/// A different group can see different fragments even for the same shape.
pub(crate) struct DeliveryBatch<'a> {
    txn: &'a Arc<DecodedTxn>,
    matches: Arc<[Match]>,
    from: usize,
    estimates: SmallVec<[(EventShape, usize); 2]>,
}

impl<'a> DeliveryBatch<'a> {
    pub(crate) fn new(txn: &'a Arc<DecodedTxn>, matches: Arc<[Match]>, from: usize) -> Self {
        Self {
            txn,
            matches,
            from,
            estimates: SmallVec::new(),
        }
    }

    /// Charge every queue independently, in registration order. Scan the
    /// matches once per distinct shape. Lookup is O(shapes), bounded by
    /// the four event flags and the two visibility variants.
    pub(crate) fn take(
        &mut self,
        shape: EventShape,
        budget: &SubBudget,
    ) -> Result<Delivery, CutOff> {
        let bytes = budget.take(self.estimated_bytes(shape))?;
        Ok(Delivery {
            txn: Arc::clone(self.txn),
            matches: Arc::clone(&self.matches),
            from: self.from,
            _bytes: Some(bytes),
        })
    }

    fn estimated_bytes(&mut self, shape: EventShape) -> usize {
        if let Some((_, bytes)) = self.estimates.iter().find(|(seen, _)| *seen == shape) {
            return *bytes;
        }
        let bytes = self.matches[self.from..]
            .iter()
            .map(|found| {
                EventSpec {
                    txn: self.txn,
                    index: found.index,
                    shape,
                    transition: found.transition,
                    boundary: found.boundary,
                    total: self.matches.len(),
                    current: 0,
                }
                .estimated_len()
            })
            .sum();
        self.estimates.push((shape, bytes));
        bytes
    }
}

/// One subscriber's queue bytes, drawn from the node's (a clone shares
/// them: the live queue and a resume's backfill draw from one budget).
#[derive(Debug, Clone)]
pub(crate) struct SubBudget {
    own: Arc<Semaphore>,
    node: NodeBudget,
}

impl SubBudget {
    /// A share of `bytes`. A delivery larger than a whole budget takes the
    /// whole budget, so it is admitted once the queue is empty: a large
    /// transaction never cuts its listener off on every reconnect.
    pub(crate) fn take(&self, bytes: usize) -> Result<BytePermit, CutOff> {
        let wanted = u32::try_from(bytes).map_err(|error| {
            // Commit limits keep a transaction far below this.
            tracing::warn!(%error, bytes, "a listener delivery exceeds every byte budget");
            CutOff::Bytes
        })?;
        let own = Arc::clone(&self.own)
            .try_acquire_many_owned(wanted.min(self.node.per_subscriber))
            .map_err(|error| no_room(&error, CutOff::Bytes))?;
        let node = Arc::clone(&self.node.pool)
            .try_acquire_many_owned(wanted.min(self.node.size))
            .map_err(|error| no_room(&error, CutOff::NodeBytes))?;
        Ok(BytePermit {
            _own: own,
            _node: node,
        })
    }
}

/// The cut-off for a budget that had no room. The semaphores are never
/// closed; if one were, its subscriber is cut off all the same.
fn no_room(error: &TryAcquireError, cut: CutOff) -> CutOff {
    match error {
        TryAcquireError::NoPermits | TryAcquireError::Closed => cut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(own: u32, node: u32) -> ListenLimits {
        ListenLimits {
            listener_queue_bytes: own,
            listen_buffer_total_bytes: node,
            ..ListenLimits::DEFAULT
        }
    }

    #[test]
    fn oversized_transaction_is_admitted_to_an_empty_queue() {
        let budget = NodeBudget::new(&limits(100, 1_000)).subscriber();
        let big = budget.take(10_000).unwrap();
        assert_eq!(budget.take(1).unwrap_err(), CutOff::Bytes);
        drop(big);
        assert!(budget.take(50).is_ok());
    }

    #[test]
    fn node_byte_pool_bounds_total_backlog() {
        let node = NodeBudget::new(&limits(100, 150));
        let (a, b) = (node.subscriber(), node.subscriber());
        let held = a.take(100).unwrap();
        assert_eq!(b.take(60).unwrap_err(), CutOff::NodeBytes);
        drop(held);
        assert!(b.take(60).is_ok());
    }

    const COMPACT: EventShape = EventShape {
        result: false,
        previous: false,
        mutations: false,
        effects: false,
        visibility: liberty_wire::ListenVisibility::Query,
    };

    fn create(index: usize) -> Match {
        Match {
            index,
            transition: liberty_wire::Transition::Appear,
            boundary: liberty_store::GrantBoundary::None,
        }
    }

    #[test]
    fn interleaved_shapes_reuse_sizes_but_each_listener_pays_its_own_bytes() {
        let txn = Arc::new(crate::event::decoded::tests::authorless_create());
        let mut batch = DeliveryBatch::new(&txn, Arc::from([create(0)]), 0);
        let with_effects = EventShape {
            effects: true,
            ..COMPACT
        };
        let node = NodeBudget::new(&ListenLimits::DEFAULT);
        let budget = node.subscriber();
        let first = batch.take(COMPACT, &budget).unwrap();
        let compact = node.size as usize - node.pool.available_permits();
        let second = batch.take(with_effects, &budget).unwrap();
        let larger = node.size as usize - node.pool.available_permits() - compact;
        assert!(larger > compact);
        assert!(Arc::ptr_eq(&first.matches, &second.matches));
        let other = node.subscriber();
        for _ in 0..128 {
            let _item = batch.take(COMPACT, &other).unwrap();
            assert_eq!(
                node.per_subscriber as usize - other.own.available_permits(),
                compact
            );
            assert_eq!(
                node.size as usize - node.pool.available_permits(),
                larger + 2 * compact
            );
        }
        assert_eq!(batch.estimates.len(), 2);
        assert!(!batch.estimates.spilled());
        drop((first, second));
        assert_eq!(node.pool.available_permits(), node.size as usize);
    }

    #[test]
    fn a_backfill_batch_only_charges_its_remaining_matches() {
        let txn = Arc::new(crate::event::decoded::tests::authorless_creates(&[
            "a", "second",
        ]));
        let matches: Arc<[Match]> = Arc::from([create(0), create(1)]);
        let node = NodeBudget::new(&ListenLimits::DEFAULT);
        let (budget, other) = (node.subscriber(), node.subscriber());
        let suffix = DeliveryBatch::new(&txn, Arc::clone(&matches), 1)
            .take(COMPACT, &budget)
            .unwrap();
        let _only_second = DeliveryBatch::new(&txn, Arc::from([create(1)]), 0)
            .take(COMPACT, &other)
            .unwrap();
        assert_eq!(suffix.from, 1);
        assert!(Arc::ptr_eq(&suffix.matches, &matches));
        assert_eq!(
            budget.own.available_permits(),
            other.own.available_permits()
        );
    }
}
