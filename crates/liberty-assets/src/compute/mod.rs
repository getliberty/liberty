//! The bounded CPU pool for image work, with load shedding (M4 Task A8),
//! and the crate's one byte budget.
//!
//! - `pool`: [`ComputePool`], transforms and upload metadata on the
//!   blocking pool behind admission, memory and CPU gates.
//! - `shed`: the admission gate (`compute_permits + compute_queue` slots).
//! - `gate`: [`ByteGate`], the one byte budget, used by the pool's decode
//!   memory and by upload buffering (`upload::stream`).

mod gate;
mod pool;
mod shed;

pub(crate) use gate::{ByteGate, BytePermit, Refused, counted_bytes};
pub use pool::{Admitted, ComputePool, DecodeMemoryBelowOneDecode};
pub(crate) use shed::admission_slots;
