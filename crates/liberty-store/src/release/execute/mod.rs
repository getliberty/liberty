//! Atomic content release execution over `Store::commit`:
//! single-snapshot view read, unarchive history restoration, `plan_release`,
//! authorization & scheduled-lock checks, and atomic `commit_txn` + schedule
//! persistence.
//!
//! - `optimistic`: `commit_release` retry loop, optimistic prepare, and `Store`
//!   release-limit accessors.
//! - `locked`: pessimistic advisory-locked path for `max_releases_per_dataset`.
//! - `plan_task`: `LoadedView`, `ReleasePlanTask`, snapshot loading, and
//!   inline vs blocking-pool dispatch.
//! - `unarchive`: loading pre-archive document revisions for `Unarchive`.

mod locked;
mod optimistic;
mod plan_task;
mod unarchive;

pub(crate) use optimistic::commit_release;
