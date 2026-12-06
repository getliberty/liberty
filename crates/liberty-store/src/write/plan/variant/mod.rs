//! Content variant batch read-set derivation, family locks, and planning
//! (`CommitBody::Variant`, M5-V2).
//!
//! # Modules
//!
//! - `read_set`: document ids to prefetch and document families to lock.
//! - `execute`: in-batch read-your-own-writes overlay and transaction planning.

mod execute;
mod read_set;

pub(super) use execute::plan_variant_batch;
pub(crate) use read_set::{VariantReadSet, variant_read_set};
