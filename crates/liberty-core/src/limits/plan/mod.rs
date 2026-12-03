//! The host plans: [`MemoryPlan`] sizes the memory budgets from the host's
//! memory, [`ThreadPlan`] the thread pools from its CPUs (`threads`).
//!
//! [`MemoryPlan`]: the memory budgets sized from the host's memory, so the
//! defaults never promise more than the host has (audit rows
//! `server/default-budgets-oversubscribe-hosts`,
//! `server/body-memory-fixed-default`). An operator's value always wins
//! over the plan; the plan sizes the rest around it.
//!
//! The usable memory is [`MemoryPlan::USABLE_SHARE`] of the host (its
//! cgroup limit, else physical RAM, as the server reads it); the other
//! quarter is left to the process itself, the page cache, the staging of
//! replies and a PostgreSQL that may share the host. It is split by weight
//! (`fill`):
//!
//! | Budget | Weight | Floor (one largest request) | Ceiling |
//! |---|---|---|---|
//! | query memory | 12 | [`MemoryPlan::QUERY_FLOOR`] | none |
//! | request text (`http.body_memory`) | 4 | the largest request once parsed | [`HttpLimits::DEFAULT`] |
//! | image decodes (`assets.decode_memory_bytes`) | 8 | one decode at the pixel limit | [`AssetLimits::DEFAULT`](super::AssetLimits::DEFAULT) |
//! | upload bodies (`assets.upload_memory_bytes`) | 2 | the largest image upload | `AssetLimits::DEFAULT` |
//! | transformed images (`assets.l1_cache_bytes`) | 1 | none | `AssetLimits::DEFAULT` |
//! | compiled queries (`query_cache.bytes`) | fixed | its value | its value |
//!
//! Without the asset service only the first two are planned, and they
//! share the usable memory alone. A budget under its floor would refuse
//! the largest legal request of its kind, so the floor wins: when the
//! floors alone exceed the usable memory the plan is
//! [`PlanFit::Overcommitted`], and says by how much, so the server can say
//! which host the configured request limits need.

mod fill;
mod sizing;
#[cfg(test)]
mod tests;
mod threads;

pub use self::sizing::{AssetDemand, AssetMemory, MemoryOverrides, MemoryPlan, PlanFit};
pub use self::threads::{ThreadOverrides, ThreadPlan};
