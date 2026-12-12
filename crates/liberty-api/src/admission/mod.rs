//! Admission: what a request must hold before it may do bounded work, and
//! for how long. The bounds middleware (`middleware::bounds`) hands each
//! request a [`RequestBudget`]; the endpoints take from it.
//!
//! - `gate`: [`AdmissionGate`](gate::AdmissionGate), [`AdmissionGates`],
//!   [`GateKind`] (its own `gate::kind` module) and [`GateSnapshot`]: the
//!   shared semaphore gate type.
//! - `budget`: [`RequestBudget`], a request's deadline and the shared
//!   query slots, result memory and request text memory.
//! - `body_memory`: the memory request text and its parsed values hold
//!   before any query slot applies.
//! - `bounded_json`: serialisation that stops at a byte limit.
//! - `pool_partition`: how the pool splits into query slots, export
//!   slots and the reserve.
//! - `commit_permits`: how many commits one dataset runs at once.
//! - `store_slot`: what store work outside the query slots holds (the
//!   pool's reserve).
//! - `listener_slot`: the cap on open listener streams.
//! - `result_memory`: the memory serialised query results hold until
//!   their response bytes are dropped (SEC-1).
//! - `staging`: the bounded memory a response written before its size was
//!   known keeps between its slot and its result memory.
//! - `peer`: the client address ([`Peer`](peer::Peer)), the per-address
//!   caps (result memory, request text, connections) and what one address
//!   may hold of the result memory.

pub(crate) mod body_memory;
pub(crate) mod bounded_json;
pub(crate) mod budget;
pub(crate) mod commit_permits;
pub(crate) mod gate;
pub(crate) mod listener_slot;
pub(crate) mod peer;
pub(crate) mod pool_partition;
pub(crate) mod result_memory;
pub(crate) mod staging;
pub(crate) mod store_slot;

pub(crate) use budget::{PageSlotBudget, RequestBudget};
pub(crate) use gate::{AdmissionGate, WaitingGate};
pub use gate::{AdmissionGates, GateKind, GateSnapshot};
