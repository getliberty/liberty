//! The 24 Mendoza operations and their opcodes, from one table.
//!
//! Field indices (`PushField`, `ObjectCopyField`, `ObjectDeleteField`) refer to
//! the n-th key of the *input* object after sorting its keys by UTF-16 code units,
//! as mendoza-js does (`Array.prototype.sort()`).
//! String slice bounds are UTF-8 byte offsets.

mod macros;
mod params;
mod table;

pub(crate) use params::{ReadParams, WriteParams};
pub use table::{Op, OpKind};
