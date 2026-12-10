//! Tenancy: what a command acts on (`target`) and whether the caller's
//! scope holds it (`resolve`).

mod resolve;
mod target;

pub(crate) use resolve::noun;
pub use resolve::{Admitted, TargetNotFound};
pub use target::Target;
