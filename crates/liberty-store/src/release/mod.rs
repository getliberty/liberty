//! Content release execution and scheduled-publish worker (M5 Tasks R2, R3).
//!
//! Releases execute as a single atomic `Store::commit` locking every document
//! family in the release through `commit_txn`. Scheduled releases are claimed
//! from `public.release_schedules` (migration `0010_release_schedules.sql`)
//! using `FOR UPDATE SKIP LOCKED`.
//!
//! # Modules
//!
//! - `execute`: atomic release execution over `Store::commit` (R2).
//! - `view`: single-snapshot release view loading (`_.releases.<id>`, versions,
//!   published documents; R2).
//! - `schedule`: `release_schedules` CRUD and atomic `ScheduleOp` writes (R2).
//! - `scheduler`: [`run_release_scheduler`], [`run_release_scheduler_once`],
//!   and `FOR UPDATE SKIP LOCKED` claims (`scheduler/claim.rs`; R2).
//! - `lock`: scheduled-release write and referenced-document delete guards (R2).
//! - `lock_tx`: which release locks a commit takes (through `crate::locks`)
//!   for release limits and TOCTOU-free scheduled-release lock checks (R2).
//! - `unarchive`: restoring archived versions from history (`lastRevision`; R2/R3).

mod execute;
mod lock;
mod lock_tx;
mod schedule;
mod scheduler;
mod unarchive;
mod view;

pub(crate) use execute::commit_release;
pub(crate) use lock::{LockExec, check_targets as check_scheduled_lock_targets};
pub(crate) use lock_tx::{
    LockStart, ScheduledLockTargets, acquire_limit_lock, acquire_schedule_lock, acquire_tx_locks,
    release_lock_ids,
};
pub(crate) use schedule::{ScheduleOp, apply_schedule_ops};
pub use scheduler::{
    AllowAllScheduledPublish, PublishAuthorization, ReleaseSchedulerReport,
    ScheduledPublishAuthorizer, run_release_scheduler, run_release_scheduler_once,
};
pub(crate) use view::release_doc_id;
