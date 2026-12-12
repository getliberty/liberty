//! [`StagingMemory`]: the bytes a response written under a store or query
//! slot may keep, once its slot is gone, while it waits for result memory
//! (audit `api/queued-response-memory`).
//!
//! A doc or GraphQL response knows its size only once written, so its
//! result memory cannot be reserved before its slot. It is charged
//! ([`ResultMemory::charge_written`](super::result_memory::ResultMemory::charge_written))
//! before the slot goes, without waiting: its exact bytes of result memory
//! when they are free now ([`Charged::Held`]); else of this staging pool,
//! which nothing waits for ([`Charged::Staged`], then
//! [`StagedJson::admit`] waits for result memory holding no slot); else
//! the JSON is dropped and the caller waits for its exact bytes holding
//! nothing, then writes again ([`Charged::Retry`]). So every byte that
//! outlives its slot is charged to exactly one of the result pool and
//! staging, and nothing waits for memory while holding a slot.
//!
//! The pool is one share per store slot (`reserve × share`): what the
//! store slots could hold written at once. One client address holds at
//! most a quarter of it and one share ([`PeerLimit`]), like result
//! memory. A try ([`PeerTable::try_charge`](super::peer::PeerTable::try_charge))
//! never queues, so nothing ever waits for staging, and it never jumps a
//! waiter queued on result memory.

use std::sync::Arc;

use tokio::sync::Semaphore;

use super::peer::{Peer, PeerLimit, PeerMemory, PooledPermit};
use super::result_memory::HeldJson;
use super::{GateKind, RequestBudget};
use crate::error::ApiError;

/// The bytes written responses may keep between their slot and their
/// result memory, shared by every request (a part of
/// [`ResultMemory`](super::result_memory::ResultMemory)).
#[derive(Debug, Clone)]
pub(crate) struct StagingMemory {
    pool: Arc<Semaphore>,
    peers: PeerMemory,
}

impl StagingMemory {
    /// One `share` for each of `slots` store slots (none: every response
    /// that misses result memory retries).
    pub(crate) fn new(slots: usize, share: u32) -> Self {
        // Lossless: a `u32` fits a `usize` on every supported target.
        let bytes = slots
            .saturating_mul(share as usize)
            .min(Semaphore::MAX_PERMITS);
        Self {
            pool: Arc::new(Semaphore::new(bytes)),
            peers: PeerMemory::new(PeerLimit::of(bytes, share)),
        }
    }

    /// `json`, of `bytes`, staged when staging has them now; else dropped,
    /// for the caller to wait for `bytes` of result memory and write again.
    pub(crate) fn stage(&self, peer: Option<Peer>, bytes: u32, json: String) -> Charged {
        match self.peers.try_charge(&self.pool, peer, bytes) {
            Some(staged) => Charged::Staged(StagedJson {
                json,
                bytes,
                _staged: staged,
            }),
            None => Charged::Retry { bytes },
        }
    }

    /// Bytes no staged response holds now.
    #[cfg(test)]
    pub(crate) fn available(&self) -> usize {
        self.pool.available_permits()
    }

    /// Client addresses that hold staging now.
    #[cfg(test)]
    pub(crate) fn peers(&self) -> usize {
        self.peers.addresses()
    }
}

/// Where a written response's bytes are charged
/// ([`ResultMemory::charge_written`](super::result_memory::ResultMemory::charge_written)).
#[derive(Debug)]
pub(crate) enum Charged {
    /// Of result memory, until its body is dropped.
    Held(HeldJson),
    /// Of staging, until [`StagedJson::admit`] has its result memory.
    Staged(StagedJson),
    /// Of nothing: the JSON is dropped. The caller waits for `bytes` of
    /// result memory, holding no slot, and writes it again.
    Retry {
        /// The written length, to wait for.
        bytes: u32,
    },
}

impl Charged {
    /// The held JSON, once a staged one has its result memory; a
    /// [`Charged::Retry`] is shed with 503 (for a caller that cannot write
    /// it again without running its work again: GraphQL).
    pub(crate) async fn admit_or_shed(self, budget: &RequestBudget) -> Result<HeldJson, ApiError> {
        match self {
            Self::Held(held) => Ok(held),
            Self::Staged(staged) => staged.admit(budget).await,
            Self::Retry { .. } => Err(ApiError::Overloaded(Some(GateKind::ResultMemory))),
        }
    }
}

/// A written response holding its exact bytes of [`StagingMemory`].
#[derive(Debug)]
pub(crate) struct StagedJson {
    json: String,
    bytes: u32,
    _staged: PooledPermit,
}

impl StagedJson {
    /// Waits, holding no slot, for this response's exact bytes of result
    /// memory until the request deadline, then gives its staging back.
    /// Dropped while waiting (cancelled or timed out), it gives back both.
    pub(crate) async fn admit(self, budget: &RequestBudget) -> Result<HeldJson, ApiError> {
        let reserved = budget
            .result_memory
            .reserve_exact(budget, self.bytes)
            .await?;
        reserved.hold(self.json)
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Poll;

    use futures_util::poll;
    use liberty_core::Limits;
    use tokio::sync::OwnedSemaphorePermit;
    use tokio::task::unconstrained;

    use super::*;
    use crate::admission::AdmissionGates;
    use crate::admission::budget::RequestAdmission;
    use crate::admission::pool_partition::PoolPartition;
    use crate::admission::result_memory::ResultMemory;
    use crate::admission::store_slot::written_reply;
    use crate::error::InternalKind;

    const SHARE: u32 = 64 << 10;
    const WRITTEN: usize = 60 << 10;

    /// A request from one address over a pool of `pool` connections with
    /// the default export cap, 64 KiB shares, and staging when `staged`.
    fn request(pool: u32, staged: bool) -> (OwnedSemaphorePermit, RequestBudget) {
        let partition = PoolPartition::of(pool, Limits::DEFAULT.http.max_concurrent_exports);
        let memory = ResultMemory::new(partition.queries(), SHARE.into());
        let slots = if staged { partition.reserve().get() } else { 0 };
        let admission = RequestAdmission::new(
            &Limits::DEFAULT.http,
            AdmissionGates::new(64, 1, partition, 1, usize::MAX),
            memory.with_staging(slots),
        );
        let peer = Peer::of(IpAddr::from([192, 0, 2, 1]));
        admission.admit(Some(peer), 0).unwrap()
    }

    /// A reply of `bytes` written under a store slot, counting its writes.
    async fn respond(
        budget: &RequestBudget,
        bytes: usize,
        writes: &AtomicUsize,
    ) -> Result<HeldJson, ApiError> {
        written_reply(budget, || async move {
            writes.fetch_add(1, Ordering::Relaxed);
            Ok("x".repeat(bytes))
        })
        .await
    }

    fn held(budget: &RequestBudget, bytes: usize) -> HeldJson {
        match budget
            .result_memory
            .charge_written(budget.peer, "x".repeat(bytes))
        {
            Ok(Charged::Held(held)) => held,
            other => panic!("{bytes} bytes not held: {other:?}"),
        }
    }

    /// Audit `api/queued-response-memory`: one address keeps a 1 KiB result
    /// unsent and sends 15 doc-sized requests, each polled once (without
    /// tokio's cooperative yields). What waits for result memory holds no
    /// store slot, and the written bytes outside the result pool never
    /// exceed staging (they were up to 14 × 60 KiB before).
    #[tokio::test]
    async fn written_responses_outside_the_result_pool_stay_within_staging() {
        for pool in [4, 5, 6, 8, 16, 32] {
            let (_request, budget) = request(pool, true);
            let staging = &budget.result_memory.staging();
            let capacity = budget.store_slots.capacity() * SHARE as usize;
            let small = held(&budget, 1024);
            let writes = AtomicUsize::new(0);
            let mut replies: Vec<_> = (0..15)
                .map(|_| Box::pin(unconstrained(respond(&budget, WRITTEN, &writes))))
                .collect();
            let (mut answered, mut pending) = (Vec::new(), 0);
            for reply in &mut replies {
                match poll!(reply) {
                    Poll::Ready(held) => answered.push(held.unwrap()),
                    Poll::Pending => pending += 1,
                }
            }
            let outside = capacity - staging.available();
            println!(
                "pool {pool}: {} answered, {pending} pending, {} KiB outside, staging {} KiB",
                answered.len(),
                outside >> 10,
                capacity >> 10,
            );
            assert_eq!(budget.store_slots.in_use(), 0, "pool {pool}");
            assert!(outside <= capacity, "pool {pool}: {outside} > {capacity}");
            assert!(!answered.is_empty() && pending > 0, "pool {pool}");
            drop((replies, answered, small));
            assert_eq!(staging.available(), capacity, "pool {pool}");
            assert_eq!(staging.peers(), 0, "pool {pool}");
        }
    }

    /// Small replies are charged exactly and at once: the same address's
    /// 15 × 1 KiB all fit a four-connection pool beside a held result.
    #[tokio::test]
    async fn exact_small_charges_all_fit_the_smallest_pool() {
        let (_request, budget) = request(4, true);
        let memory = &budget.result_memory;
        let replies: Vec<_> = (0..16).map(|_| held(&budget, 1024)).collect();
        assert_eq!(memory.available(), SHARE as usize - 16 * 1024);
        drop(replies);
        assert_eq!(memory.available(), SHARE as usize);
        assert_eq!(memory.peers(), 0);
    }

    /// A reply of exactly one share is charged; one byte more is a bug.
    #[test]
    fn exactly_one_share_is_charged_and_more_is_a_500() {
        let (_request, budget) = request(4, true);
        let whole = held(&budget, SHARE as usize);
        assert_eq!(budget.result_memory.available(), 0);
        drop(whole);
        let over = budget
            .result_memory
            .charge_written(budget.peer, "x".repeat(SHARE as usize + 1));
        assert!(
            matches!(over, Err(ApiError::Internal(InternalKind::Failure(_)))),
            "{over:?}"
        );
        assert_eq!(budget.result_memory.available(), SHARE as usize);
    }

    /// A try never takes bytes a queued waiter is collecting.
    #[tokio::test]
    async fn a_try_does_not_jump_a_queued_waiter() {
        let (_request, budget) = request(4, true);
        let small = held(&budget, 1024);
        let other = RequestBudget {
            peer: None,
            ..budget.clone()
        };
        let mut waiter = Box::pin(budget.result_memory.reserve(&other));
        assert!(poll!(&mut waiter).is_pending());
        let charged = budget.result_memory.charge_written(None, "1".to_owned());
        assert!(matches!(charged, Ok(Charged::Staged(_))), "{charged:?}");
        drop((charged, small));
        assert!(poll!(&mut waiter).is_ready());
    }

    /// Dropping a staged reply or a retrying one while it waits gives back
    /// every byte of result memory and staging it held or had collected.
    #[tokio::test]
    async fn cancelled_replies_give_every_permit_back() {
        let (_request, budget) = request(4, true);
        let (memory, staging) = (&budget.result_memory, budget.result_memory.staging());
        let capacity = staging.available();
        let small = held(&budget, 1024);
        let big = held(&budget, WRITTEN);
        let writes = AtomicUsize::new(0);
        let mut staged = Box::pin(unconstrained(respond(&budget, WRITTEN, &writes)));
        assert!(poll!(&mut staged).is_pending());
        assert_eq!(staging.available(), capacity - WRITTEN);
        let mut retried = Box::pin(unconstrained(respond(&budget, WRITTEN, &writes)));
        assert!(poll!(&mut retried).is_pending());
        assert_eq!(
            staging.available(),
            capacity - WRITTEN,
            "retry stages nothing"
        );
        drop((staged, retried, big));
        assert_eq!(staging.available(), capacity);
        assert_eq!(staging.peers(), 0);
        assert_eq!(memory.available(), SHARE as usize - 1024);
        drop(small);
        assert_eq!((memory.available(), memory.peers()), (SHARE as usize, 0));
    }

    /// With no staging room, the JSON is dropped, its length waited for
    /// holding no store slot, and the reply written again; a rewrite that
    /// outgrew the wait is charged anew.
    #[tokio::test]
    async fn a_retry_writes_again_once_its_bytes_are_free() {
        let (_request, budget) = request(4, false);
        let small = held(&budget, 1024);
        let big = held(&budget, WRITTEN);
        let writes = AtomicUsize::new(0);
        let lengths = [WRITTEN, WRITTEN + 2048];
        let mut reply = Box::pin(unconstrained(written_reply(&budget, || {
            let bytes = lengths[writes.fetch_add(1, Ordering::Relaxed)];
            async move { Ok("x".repeat(bytes)) }
        })));
        assert!(poll!(&mut reply).is_pending());
        assert_eq!(budget.store_slots.in_use(), 0);
        drop(big);
        let polled = poll!(&mut reply);
        let Poll::Ready(Ok(reply)) = polled else {
            panic!("the reply did not get its memory: {polled:?}");
        };
        assert_eq!(writes.load(Ordering::Relaxed), 2);
        assert_eq!(
            budget.result_memory.available(),
            SHARE as usize - 1024 - (WRITTEN + 2048)
        );
        drop((reply, small));
        assert_eq!(budget.result_memory.available(), SHARE as usize);
    }

    /// GraphQL cannot write again without running its query again: with
    /// neither result memory nor staging free, it is shed with 503.
    #[tokio::test]
    async fn a_reply_with_no_room_is_shed_when_it_cannot_be_written_again() {
        let (_request, budget) = request(4, false);
        let whole = held(&budget, SHARE as usize);
        let charged = budget
            .result_memory
            .charge_written(budget.peer, "{}".to_owned())
            .unwrap();
        assert!(matches!(charged, Charged::Retry { bytes: 2 }));
        let shed = charged.admit_or_shed(&budget).await;
        assert!(
            matches!(
                shed,
                Err(ApiError::Overloaded(Some(GateKind::ResultMemory)))
            ),
            "{shed:?}"
        );
        drop(whole);
    }
}
