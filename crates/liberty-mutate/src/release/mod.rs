//! Content release state machine.
//!
//! Pure planner: turns a [`ReleaseAction`] and the release's current
//! [`ReleaseView`] into a [`ReleasePlan`] of plain [`crate::Mutation`]s, the
//! resulting [`liberty_core::ReleaseState`], any [`ScheduleChange`] for the
//! store's `release_schedules` table, and any history revisions `unarchive`
//! must restore. No I/O.
//!
//! # Modules
//!
//! - `model`: [`ReleaseAction`], [`ReleaseActionKind`], [`ReleaseIfExists`],
//!   [`ReleaseView`], [`ReleasePlan`], [`ScheduleChange`].
//! - `state`: lifecycle transition table and transient-state guards.
//! - `metadata`: `release.edit` metadata path rules and default metadata.
//! - `versions`: version document expansion for publish, archive and unarchive.
//! - `plan`: [`plan_release`] entry point.
//! - `error`: [`ReleaseError`].

mod error;
mod metadata;
mod model;
mod plan;
mod state;
mod versions;

pub use error::ReleaseError;
pub use model::{
    ReleaseAction, ReleaseActionKind, ReleaseIfExists, ReleasePlan, ReleaseView, ScheduleChange,
};
pub use plan::plan_release;
