//! [`AdmissionGate`]: one semaphore-backed admission gate shared by requests,
//! listeners, query slots, export slots and store reserve slots, with its [`GateKind`],
//! configured capacity and lock-free `in_use()` count.
//!
//! [`AppState`](crate::AppState) owns the server's [`AdmissionGates`] so the
//! bounds middleware (`middleware::bounds`) and telemetry observable callbacks
//! (`liberty-server`) read the exact same semaphores with zero duplication.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tokio::time::Instant;

use super::kind::GateKind;
use crate::admission::RequestBudget;
use crate::admission::peer::ExportSlots;
use crate::admission::pool_partition::PoolPartition;
use crate::admission::store_slot::StoreSlots;
use crate::error::ApiError;

/// Tracks which admission gate a request is currently blocked waiting on, so
/// the outer request deadline (`middleware::bounds`) attributes a timeout
/// during admission to that gate deterministically even when the outer timer
/// fires first.
#[derive(Debug, Clone, Default)]
pub(crate) struct WaitingGate(Arc<AtomicU8>);

impl WaitingGate {
    /// Marks the request as waiting on `gate` until the returned guard drops,
    /// restoring any enclosing gate on drop (nestable).
    pub(crate) fn enter(&self, gate: GateKind) -> WaitingGuard<'_> {
        let prev = self.0.swap(gate.to_u8(), Ordering::Relaxed);
        WaitingGuard {
            cell: &self.0,
            prev,
        }
    }

    /// The gate the request is currently blocked waiting on, if any.
    pub(crate) fn current(&self) -> Option<GateKind> {
        GateKind::from_u8(self.0.load(Ordering::Relaxed))
    }
}

/// RAII guard restoring [`WaitingGate`] once the acquire finishes or drops.
pub(crate) struct WaitingGuard<'a> {
    cell: &'a AtomicU8,
    prev: u8,
}

impl Drop for WaitingGuard<'_> {
    fn drop(&mut self) {
        self.cell.store(self.prev, Ordering::Relaxed);
    }
}

/// Snapshot of one admission gate's current occupancy and configured capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GateSnapshot {
    /// Which gate (`liberty.gate`).
    pub gate: GateKind,
    /// Slots currently held.
    pub in_use: usize,
    /// Configured slot capacity.
    pub capacity: usize,
}

/// One semaphore-backed admission gate: kind, capacity and shared permits.
/// Cheap to clone (one `Arc` pointer, matching `Arc<Semaphore>` in size).
#[derive(Debug, Clone)]
pub(crate) struct AdmissionGate(Arc<GateInner>);

#[derive(Debug)]
struct GateInner {
    kind: GateKind,
    capacity: usize,
    permits: Arc<Semaphore>,
}

impl AdmissionGate {
    /// A gate of `kind` with `capacity` slots.
    pub(crate) fn new(kind: GateKind, capacity: usize) -> Self {
        Self(Arc::new(GateInner {
            kind,
            capacity,
            permits: Arc::new(Semaphore::new(capacity)),
        }))
    }

    /// Which gate this is.
    pub(crate) fn kind(&self) -> GateKind {
        self.0.kind
    }

    /// Configured total capacity (slots).
    pub(crate) fn capacity(&self) -> usize {
        self.0.capacity
    }

    /// Slots currently held (`capacity - available_permits`), saturating so
    /// concurrent acquire/release never underflows. `O(1)`, lock-free.
    pub(crate) fn in_use(&self) -> usize {
        self.0
            .capacity
            .saturating_sub(self.0.permits.available_permits())
    }

    /// Point-in-time occupancy and capacity of this gate. `O(1)`, lock-free.
    pub(crate) fn snapshot(&self) -> GateSnapshot {
        GateSnapshot {
            gate: self.kind(),
            in_use: self.in_use(),
            capacity: self.capacity(),
        }
    }

    /// Non-blocking load shedding: acquires one permit immediately, or
    /// returns the semaphore's refusal.
    pub(crate) fn try_acquire(&self) -> Result<OwnedSemaphorePermit, TryAcquireError> {
        Arc::clone(&self.0.permits).try_acquire_owned()
    }

    /// Waits for one permit until `budget.deadline`, recording this gate on
    /// `budget.waiting_gate` while suspended; on timeout returns
    /// [`ApiError::Timeout`] attributed to this gate.
    pub(crate) async fn acquire_for(
        &self,
        budget: &RequestBudget,
        what: &'static str,
    ) -> Result<OwnedSemaphorePermit, ApiError> {
        self.acquire_with_gate(&budget.waiting_gate, budget.deadline, budget.timeout, what)
            .await
    }

    /// Waits for one permit until `deadline`, recording this gate on
    /// `waiting_gate` while suspended.
    pub(crate) async fn acquire_with_gate(
        &self,
        waiting_gate: &WaitingGate,
        deadline: Instant,
        timeout: Duration,
        what: &'static str,
    ) -> Result<OwnedSemaphorePermit, ApiError> {
        let waiting = waiting_gate.enter(self.0.kind);
        let permit = self.acquire_until(deadline, timeout, what).await;
        drop(waiting);
        permit
    }

    /// Waits for one permit until `deadline`; on timeout returns
    /// [`ApiError::Timeout`], logged as no `what` before the deadline.
    pub(crate) async fn acquire_until(
        &self,
        deadline: Instant,
        timeout: Duration,
        what: &'static str,
    ) -> Result<OwnedSemaphorePermit, ApiError> {
        tokio::time::timeout_at(deadline, Arc::clone(&self.0.permits).acquire_owned())
            .await
            .map_err(|elapsed| {
                tracing::warn!(%elapsed, "no {what} before the request deadline");
                ApiError::Timeout {
                    duration: timeout,
                    gate: Some(self.0.kind),
                }
            })?
            .map_err(|closed| ApiError::internal(format!("{what} closed: {closed}")))
    }
}

/// Read-only handle to the server's admission gates
/// ([`AppState::admission_gates`](crate::AppState::admission_gates)), shared
/// with `middleware::bounds` and telemetry observable callbacks. Cheap to
/// clone (`Arc` per gate).
#[derive(Debug, Clone)]
pub struct AdmissionGates {
    pub(crate) requests: AdmissionGate,
    pub(crate) listeners: AdmissionGate,
    pub(crate) query_slots: AdmissionGate,
    pub(crate) exports: ExportSlots,
    pub(crate) store_slots: StoreSlots,
}

impl AdmissionGates {
    /// Builds the five admission gates from the server's configured bounds
    /// and the pool's `partition`; one client address holds at most
    /// `exports_per_peer` export slots and holds or waits for at most
    /// `store_slot_requests_per_peer` store slots.
    pub(crate) fn new(
        max_concurrent_requests: usize,
        max_listeners: usize,
        partition: PoolPartition,
        exports_per_peer: usize,
        store_slot_requests_per_peer: usize,
    ) -> Self {
        Self {
            requests: AdmissionGate::new(GateKind::Requests, max_concurrent_requests),
            listeners: AdmissionGate::new(GateKind::Listeners, max_listeners),
            query_slots: AdmissionGate::new(GateKind::QuerySlot, partition.queries().get()),
            exports: ExportSlots::new(partition.exports(), exports_per_peer),
            store_slots: StoreSlots::new(partition.reserve().get(), store_slot_requests_per_peer),
        }
    }

    /// Current occupancy and capacity of the observed admission gates
    /// (`requests`, `listeners`, `query_slot`, `export`). `O(1)`, lock-free,
    /// zero heap allocations.
    pub fn snapshots(&self) -> [GateSnapshot; 4] {
        [
            self.requests.snapshot(),
            self.listeners.snapshot(),
            self.query_slots.snapshot(),
            self.exports.snapshot(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_tracks_in_use_and_capacity_across_acquire_and_drop() {
        let gate = AdmissionGate::new(GateKind::Requests, 2);
        assert_eq!(gate.kind(), GateKind::Requests);
        assert_eq!(gate.capacity(), 2);
        assert_eq!(gate.in_use(), 0);

        let first = gate.try_acquire().unwrap();
        assert_eq!(gate.in_use(), 1);
        let second = gate.try_acquire().unwrap();
        assert_eq!(gate.in_use(), 2);
        assert!(gate.try_acquire().is_err());

        drop(first);
        assert_eq!(gate.in_use(), 1);
        drop(second);
        assert_eq!(gate.in_use(), 0);
    }

    #[tokio::test]
    async fn gate_acquire_until_times_out_when_saturated() {
        let gate = AdmissionGate::new(GateKind::QuerySlot, 1);
        let _held = gate.try_acquire().unwrap();
        let timeout = Duration::from_millis(20);
        let deadline = Instant::now() + timeout;
        let err = gate
            .acquire_until(deadline, timeout, "query slot")
            .await
            .unwrap_err();
        assert_eq!(
            err,
            ApiError::Timeout {
                duration: timeout,
                gate: Some(GateKind::QuerySlot),
            }
        );
        assert_eq!(gate.in_use(), 1);
    }

    #[test]
    fn admission_gates_snapshots_cover_requests_listeners_query_and_export_slots() {
        let gates = AdmissionGates::new(4, 3, PoolPartition::of(5, 4), 1, 1);
        let _req = gates.requests.try_acquire().unwrap();
        let _lis = gates.listeners.try_acquire().unwrap();
        let snaps = gates.snapshots();
        assert_eq!(
            snaps,
            [
                GateSnapshot {
                    gate: GateKind::Requests,
                    in_use: 1,
                    capacity: 4,
                },
                GateSnapshot {
                    gate: GateKind::Listeners,
                    in_use: 1,
                    capacity: 3,
                },
                GateSnapshot {
                    gate: GateKind::QuerySlot,
                    in_use: 0,
                    capacity: 2,
                },
                GateSnapshot {
                    gate: GateKind::Export,
                    in_use: 0,
                    capacity: 1,
                },
            ]
        );
    }

    #[test]
    fn waiting_gate_restores_nested_and_unwound_gates() {
        let waiting = WaitingGate::default();
        assert_eq!(waiting.current(), None);

        {
            let outer = waiting.enter(GateKind::QuerySlot);
            assert_eq!(waiting.current(), Some(GateKind::QuerySlot));
            {
                let inner = waiting.enter(GateKind::DbPool);
                assert_eq!(waiting.current(), Some(GateKind::DbPool));
                drop(inner);
            }
            assert_eq!(waiting.current(), Some(GateKind::QuerySlot));
            drop(outer);
        }
        assert_eq!(waiting.current(), None);

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _outer = waiting.enter(GateKind::QuerySlot);
            let _inner = waiting.enter(GateKind::DbPool);
            assert_eq!(waiting.current(), Some(GateKind::DbPool));
            panic!("simulated unwind");
        }));
        assert!(panicked.is_err());
        assert_eq!(waiting.current(), None);
    }
}
