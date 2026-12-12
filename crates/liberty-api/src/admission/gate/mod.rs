//! Admission gates: the semaphores every bounded resource is admitted
//! through, and the closed set of gate names they report under.
//!
//! - `semaphore`: [`AdmissionGate`], [`AdmissionGates`], [`GateSnapshot`]
//!   and [`WaitingGate`]: one semaphore-backed gate, the server's set of
//!   them, and which gate a waiting request is blocked on.
//! - `kind`: [`GateKind`], the gates as exported on `liberty.gate`.

mod kind;
mod semaphore;

pub use kind::GateKind;
pub(crate) use semaphore::{AdmissionGate, WaitingGate};
pub use semaphore::{AdmissionGates, GateSnapshot};
