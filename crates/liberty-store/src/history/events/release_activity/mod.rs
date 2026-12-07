//! Release activity events (`/data/history/{ds}/events/releases/{id}`),
//! sharing `release.rs`'s lifecycle replay and streaming bounded batches of
//! version document creates/discards from `txn_docs`.

mod model;
mod read;
mod versions;

pub use model::{
    ReleaseActivityEvent, ReleaseActivityKind, ReleaseEventsCursor, ReleaseEventsCursorError,
    ReleaseEventsPage, ReleaseEventsRequest,
};
pub(crate) use read::read_release_events;
