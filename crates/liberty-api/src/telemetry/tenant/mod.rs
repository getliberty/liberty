//! The tenant rule: which (project, dataset) pairs metrics may name
//! ([`TenantAttribution`]) and the bounded lock-free table of admitted pairs
//! ([`TenantTable`]).
//!
//! # Modules
//!
//! - `attribution`: [`Completion`] and [`TenantAttribution`].
//! - `table`: [`TenantTable`], lock-free admitted pair lookup and bounded
//!   admission.

mod attribution;
mod table;
#[cfg(test)]
mod tests;

pub use attribution::{Completion, TenantAttribution};
pub(super) use table::TenantTable;
