//! Planning for `CommitBody::Release`: groups a single-snapshot
//! release view, runs `liberty_mutate::plan_release`, enforces
//! `ReleaseLimits`, plans the resulting mutations via `plan_transaction`, and
//! encodes `CommitArgs` with full family guards and atomic `ScheduleOp`s.
//!
//! - `action`: per-action release planning, limits, and unarchive restores.
//! - `commit`: `plan_release_commit` orchestration and `ScheduleOp` resolution.
//! - `overlay`: in-memory document overlay across actions in multi-action batches.
//! - `rows`: snapshot row grouping, family guard construction, and wire logging.

mod action;
mod commit;
mod overlay;
mod rows;

pub(super) use commit::plan_release_batch;
pub(crate) use commit::{ReleasePlanInput, plan_release_commit};
pub(crate) use rows::group_release_rows;
