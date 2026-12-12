//! [`RequestBudget`]: what one request may spend, inserted by the bounds
//! middleware (`middleware::bounds`) and read by endpoints that do bounded
//! work: its start, its deadline, the query slots and the memory their
//! results may hold ([`ResultMemory`]), so a query waits for both and stops
//! evaluating at the same instant the router gives up on it.

use std::sync::Arc;
use std::time::Duration;

use liberty_core::HttpLimits;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tokio::time::Instant;

use super::body_memory::{BodyMemory, BodyMemoryFull, BodyPool};
use super::bounded_json::bounded_json;
use super::peer::Peer;
use super::result_memory::ResultMemory;
use super::store_slot::StoreSlots;
use super::{AdmissionGate, AdmissionGates, GateKind, WaitingGate};
use crate::error::{ApiError, RequiredExtension};
use crate::extract::from_parts_extractor;

/// Process-wide gates, result reservations and request memory for a transport.
#[derive(Debug)]
pub(crate) struct RequestAdmission {
    gates: AdmissionGates,
    results: ResultMemory,
    bodies: BodyPool,
    pub(crate) timeout: Duration,
}

impl RequestAdmission {
    pub(crate) fn new(limits: &HttpLimits, gates: AdmissionGates, results: ResultMemory) -> Self {
        Self {
            gates,
            results,
            bodies: BodyPool::of(limits),
            timeout: limits.request_timeout,
        }
    }

    /// Shed immediately on overload. The caller holds the permit until its
    /// response is ready. Body frames are charged incrementally by HTTP.
    pub(crate) fn admit(
        &self,
        peer: Option<Peer>,
        input_bytes: usize,
    ) -> Result<(OwnedSemaphorePermit, RequestBudget), ApiError> {
        let slot = self
            .gates
            .requests
            .try_acquire()
            .map_err(|error| match error {
                TryAcquireError::NoPermits => ApiError::Overloaded(Some(GateKind::Requests)),
                TryAcquireError::Closed => ApiError::internal("request admission gate closed"),
            })?;
        let body_memory = BodyMemory::for_request(&self.bodies, peer);
        body_memory
            .charge(input_bytes)
            .map_err(|BodyMemoryFull| ApiError::Overloaded(Some(GateKind::Requests)))?;
        let started = Instant::now();
        let budget = RequestBudget {
            started,
            deadline: started + self.timeout,
            timeout: self.timeout,
            query_slots: self.gates.query_slots.clone(),
            store_slots: self.gates.store_slots.clone(),
            result_memory: self.results.clone(),
            body_memory,
            peer,
            waiting_gate: WaitingGate::default(),
        };
        Ok((slot, budget))
    }
}

/// What one request may spend.
#[derive(Debug, Clone)]
pub(crate) struct RequestBudget {
    /// When the request started.
    pub(crate) started: Instant,
    /// When the router gives up on it.
    pub(crate) deadline: Instant,
    /// The configured timeout (for the error text).
    pub(crate) timeout: Duration,
    /// GROQ evaluations allowed at once (shared by every request).
    pub(crate) query_slots: AdmissionGate,
    /// The pool's reserve, for store work outside the query slots
    /// ([`StoreSlot`](super::store_slot::StoreSlot); shared by every
    /// request).
    pub(crate) store_slots: StoreSlots,
    /// The memory their serialised results may hold (shared by every
    /// request).
    pub(crate) result_memory: ResultMemory,
    /// The request text it holds and may add (`body_memory`).
    pub(crate) body_memory: BodyMemory,
    /// The client address, when the request came through the server's
    /// accept loop (`serve`).
    pub(crate) peer: Option<Peer>,
    /// The admission gate this request is currently waiting on, shared with
    /// `middleware::bounds` so outer deadline expiry attributes the refusal.
    pub(crate) waiting_gate: WaitingGate,
}

/// Slim admission handle for long-lived streams and upgraded WebSocket
/// connections that need per-page or per-RPC [`StoreSlot`](super::store_slot::StoreSlot)
/// acquisition after the HTTP response head has been sent.
///
/// Explicitly omits `body_memory` and `result_memory` so long-lived streams and
/// sockets never pin request-text memory (`BodyPool`) for their lifetime.
#[derive(Debug, Clone)]
pub(crate) struct PageSlotBudget {
    /// The pool's reserve, for store work outside query slots.
    pub(crate) store_slots: StoreSlots,
    /// Per-page / per-RPC store slot wait budget.
    pub(crate) timeout: Duration,
    /// The client address, when the request came through `serve`.
    pub(crate) peer: Option<Peer>,
    /// Shared admission-gate attribution cell.
    pub(crate) waiting_gate: WaitingGate,
}

impl RequestBudget {
    /// Drops `body_memory`, `result_memory`, and `query_slots`, retaining only
    /// what [`StoreSlot::take_for_page`](super::store_slot::StoreSlot::take_for_page)
    /// needs for a long-lived stream or upgraded WebSocket.
    pub(crate) fn into_page_slot_budget(self) -> PageSlotBudget {
        PageSlotBudget {
            store_slots: self.store_slots,
            timeout: self.timeout,
            peer: self.peer,
            waiting_gate: self.waiting_gate,
        }
    }

    /// Write one compact response under the store slot, up to and including
    /// its share; charge it before the slot goes
    /// (`store_slot::written_reply`, `CatalogReply::json`).
    pub(crate) fn compact_json(
        &self,
        output: &impl serde::Serialize,
        too_large: impl FnOnce() -> ApiError,
    ) -> Result<String, ApiError> {
        let limit = self.result_memory.share().into();
        match bounded_json(output, limit, serde_json::ser::CompactFormatter) {
            Ok(bytes) => String::from_utf8(bytes)
                .map_err(|error| ApiError::internal(format!("JSON response: {error}"))),
            Err(error) if error.is_io() => Err(too_large()),
            Err(error) => Err(ApiError::internal(format!("JSON response: {error}"))),
        }
    }

    /// Milliseconds since the request started (the `ms` of responses).
    pub(crate) fn elapsed_ms(&self) -> u64 {
        let elapsed = self.started.elapsed();
        elapsed
            .as_secs()
            .saturating_mul(1000)
            .saturating_add(u64::from(elapsed.subsec_millis()))
    }

    /// `permits` of `semaphore`, waited for until the deadline; then the
    /// timeout, logged as no `what` before the deadline.
    pub(crate) async fn acquire(
        &self,
        semaphore: Arc<Semaphore>,
        permits: u32,
        what: &'static str,
    ) -> Result<OwnedSemaphorePermit, ApiError> {
        tokio::time::timeout_at(self.deadline, semaphore.acquire_many_owned(permits))
            .await
            .map_err(|elapsed| {
                tracing::warn!(%elapsed, "no {what} before the request deadline");
                ApiError::Timeout {
                    duration: self.timeout,
                    gate: self.waiting_gate.current(),
                }
            })?
            .map_err(|closed| ApiError::internal(format!("{what} closed: {closed}")))
    }
    /// Reads the request's [`RequestBudget`] from `parts`.
    pub(crate) fn from_parts(parts: &http::request::Parts) -> Result<Self, ApiError> {
        let budget = parts.extensions.get::<Self>().cloned();
        budget.ok_or_else(|| ApiError::missing_layer("RequestBudget", RequiredExtension::Bounds))
    }
}

from_parts_extractor!(RequestBudget, Self::from_parts);
