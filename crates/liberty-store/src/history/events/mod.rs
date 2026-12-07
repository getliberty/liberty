//! A document's lifecycle events (`/data/history/{ds}/events/documents/{id}`), derived incrementally from the sequenced log only.
//!
//! # Modules
//!
//! - `model`: [`EventsRequest`], [`EventsPage`], [`DocumentEvent`],
//!   [`DocumentEventKind`], [`PublishCause`], [`ScheduleState`].
//! - `family`: per-member checkpoints (`checkpoint.sql`) and bounded backward
//!   write batches (`family.sql`).
//! - `release`: release lifecycle transitions (`release.sql`) for schedule,
//!   unschedule, and scheduled-publish events.
//! - `state`: [`FamilyState`] live-member checkpoint stepped backward by `derive`.
//! - `derive`: the one event deriver (`EventDeriver`) over family writes and
//!   release transitions (pure).
//! - `read`: one bounded page for a caller (checkpoint + batched backward scan).
//! - `release_activity`: release activity events (`/events/releases/{id}`).

mod derive;
mod family;
mod model;
mod read;
mod release;
mod release_activity;
mod state;

pub use model::{
    DocumentEvent, DocumentEventKind, EventsPage, EventsRequest, PublishCause, ScheduleState,
};
pub(crate) use read::read_events;
pub(crate) use release_activity::read_release_events;
pub use release_activity::{
    ReleaseActivityEvent, ReleaseActivityKind, ReleaseEventsCursor, ReleaseEventsCursorError,
    ReleaseEventsPage, ReleaseEventsRequest,
};
