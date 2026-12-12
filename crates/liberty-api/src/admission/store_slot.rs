//! [`StoreSlot`]: what an endpoint holds while it asks the store outside a
//! query slot (doc, CORS check, project and dataset reads and writes,
//! settings, the listen and live dataset checks). There are
//! [`reserve`](super::pool_partition::PoolPartition::reserve) of them, the pool's
//! reserve, so however many such requests arrive they hold at most the
//! reserve's connections and the query slots keep theirs (security audit
//! 2026-12-05, `sec/pool-reserve-unenforced`).
//!
//! A handler takes it as an extractor argument, so it is held from before
//! the handler runs until it returns (a listener's stream does not hold
//! it). Waiting for one ends at the request deadline, like a query slot
//! (504): a burst queues behind the reserve instead of failing.
//!
//! One client address holds or waits for at most
//! `HttpLimits::max_store_slot_requests_per_peer` of them ([`StoreSlots`],
//! audit row `api/store-slot-queue-fairness`); past it a request is shed
//! at once with 503, so one client's burst queues at most that many ahead
//! of every other client's requests. The bound is a per-key semaphore
//! taken before the shared FIFO queue (as nginx's `limit_conn` per key in
//! front of one upstream queue), so within one address the order stays
//! first in, first out, and the queue itself is unchanged: one lock to
//! take the address's permit, one to give it back.
//!
//! A reply written under the slot is charged before the slot goes and
//! never waits for memory with it ([`written_reply`], `staging`).

use axum::extract::FromRequestParts;
use http::request::Parts;
use tokio::sync::OwnedSemaphorePermit;

use super::peer::{Peer, PeerPermit, PeerTable};
use super::result_memory::{HeldJson, ResultReservation};
use super::staging::Charged;
use super::{AdmissionGate, GateKind, PageSlotBudget, RequestBudget, WaitingGate};
use crate::error::ApiError;

/// The pool's reserve, and what one client address may hold or wait for
/// of it. Cheap to clone (two `Arc`s).
#[derive(Debug, Clone)]
pub(crate) struct StoreSlots {
    gate: AdmissionGate,
    per_peer: PeerTable,
}

impl StoreSlots {
    /// `slots` store slots, of which one address may hold or wait for
    /// `per_peer` at once.
    pub(crate) fn new(slots: usize, per_peer: usize) -> Self {
        Self {
            gate: AdmissionGate::new(GateKind::DbPool, slots),
            per_peer: PeerTable::new(per_peer),
        }
    }

    /// Configured slots.
    pub(crate) fn capacity(&self) -> usize {
        self.gate.capacity()
    }

    /// Slots held now.
    #[cfg(test)]
    pub(crate) fn in_use(&self) -> usize {
        self.gate.in_use()
    }
}

/// One of the pool's reserve connections, held until dropped.
#[derive(Debug)]
pub(crate) struct StoreSlot {
    _permit: OwnedSemaphorePermit,
    /// One of its address's store-slot requests, held while it waits and
    /// while it holds the slot.
    _peer: Option<PeerPermit>,
}

impl StoreSlot {
    /// Waits for a store slot until `budget`'s deadline (then the
    /// timeout), for a handler that asks the store only on some paths;
    /// shed with 503 at once when its address already holds or waits for
    /// its share (`max_store_slot_requests_per_peer`).
    pub(crate) async fn take(budget: &RequestBudget) -> Result<Self, ApiError> {
        Self::take_with(
            &budget.store_slots,
            budget.peer,
            &budget.waiting_gate,
            budget.deadline,
            budget.timeout,
        )
        .await
    }

    /// Waits for a store slot for one page of a stream or upgraded WebSocket
    /// that has already released `BodyMemory` / `ResultMemory`: up to the
    /// request timeout from now, holding the slot only while the store reads.
    pub(crate) async fn take_for_page(budget: &PageSlotBudget) -> Result<Self, ApiError> {
        let deadline = tokio::time::Instant::now() + budget.timeout;
        Self::take_with(
            &budget.store_slots,
            budget.peer,
            &budget.waiting_gate,
            deadline,
            budget.timeout,
        )
        .await
    }

    async fn take_with(
        slots: &StoreSlots,
        peer: Option<Peer>,
        waiting_gate: &WaitingGate,
        deadline: tokio::time::Instant,
        timeout: std::time::Duration,
    ) -> Result<Self, ApiError> {
        let peer = match peer {
            Some(peer) => Some(slots.per_peer.try_take(peer).ok_or_else(|| {
                tracing::debug!(
                    ?peer,
                    "store slot request shed: its address holds its share"
                );
                ApiError::Overloaded(Some(GateKind::DbPool))
            })?),
            None => None,
        };
        let permit = slots
            .gate
            .acquire_with_gate(waiting_gate, deadline, timeout, "store slot")
            .await?;
        Ok(Self {
            _permit: permit,
            _peer: peer,
        })
    }
}

impl<S: Send + Sync> FromRequestParts<S> for StoreSlot {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Self::take(&RequestBudget::from_request_parts(parts, state).await?).await
    }
}

/// A reply `write` makes under a store slot, its exact bytes charged before
/// the slot goes (`staging`): held, or staged and then admitted to result
/// memory holding no slot. When neither has them, the JSON is dropped, its
/// length waited for holding nothing, and `write` runs again under a fresh
/// slot; a rewrite that outgrew that wait gives it back and is charged
/// anew. Ends at the request deadline (504) like every wait here. The fast
/// path adds no wait beyond the slot's.
pub(crate) async fn written_reply<W, F>(
    budget: &RequestBudget,
    mut write: W,
) -> Result<HeldJson, ApiError>
where
    W: FnMut() -> F,
    F: Future<Output = Result<String, ApiError>>,
{
    let memory = &budget.result_memory;
    let mut reserved: Option<ResultReservation> = None;
    loop {
        let charged = {
            let _slot = StoreSlot::take(budget).await?;
            let json = write().await?;
            match reserved.take() {
                Some(reserved) if json.len() as u64 <= reserved.bytes() => {
                    Charged::Held(reserved.hold(json)?)
                }
                // Give back a wait the rewrite outgrew before charging anew.
                outgrown => {
                    drop(outgrown);
                    memory.charge_written(budget.peer, json)?
                }
            }
        };
        match charged {
            Charged::Held(held) => return Ok(held),
            Charged::Staged(staged) => return staged.admit(budget).await,
            Charged::Retry { bytes } => {
                reserved = Some(memory.reserve_exact(budget, bytes).await?);
            }
        }
    }
}

/// A catalog read whose compact JSON is charged from before the bounded
/// title lookup until the response is sent. Always reserve memory first so a
/// slow reader cannot strand a store slot. Cancellation drops both guards.
pub(crate) struct CatalogReply<'a> {
    budget: &'a RequestBudget,
    result: ResultReservation,
    slot: Option<StoreSlot>,
}

impl<'a> CatalogReply<'a> {
    /// The caller already has all the data needed to build this reply.
    pub(crate) async fn local(budget: &'a RequestBudget) -> Result<Self, ApiError> {
        Ok(Self {
            budget,
            result: budget.result_memory.reserve(budget).await?,
            slot: None,
        })
    }

    /// Keep a store slot for all reads that supply this response.
    pub(crate) async fn stored(budget: &'a RequestBudget) -> Result<Self, ApiError> {
        let mut reply = Self::local(budget).await?;
        reply.slot = Some(StoreSlot::take(budget).await?);
        Ok(reply)
    }

    /// Release the rows and store slot here. Only the exact wire bytes
    /// stay charged to the client and global pools, without a second wait.
    pub(crate) fn json(
        self,
        output: impl serde::Serialize,
        too_large: impl FnOnce() -> ApiError,
    ) -> Result<HeldJson, ApiError> {
        let json = self.budget.compact_json(&output, too_large)?;
        drop(output);
        self.result.hold(json)
    }
}

#[cfg(test)]
mod tests;
