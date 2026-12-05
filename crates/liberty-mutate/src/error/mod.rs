//! Errors: the public [`Error`] callers branch on, and the internal
//! [`Fault`] the walk returns before the operation and path are known.

mod dmp;
mod fault;
mod patch;

pub use dmp::DmpError;
pub(crate) use fault::Fault;
pub use fault::{ApplyFault, LimitKind};
pub use patch::{Error, ErrorClass, Span};
