//! Listener integration tests (`#[sqlx::test]`: this checkout's test
//! Postgres). Human review: concurrency, resume, read access.
//!
//! - `fixture`: a store with one dataset, a hub, listener events as JSON.
//! - `changes`: listen, resume and the webhook worker see the same changes.
//! - `events`: the wire facts of `mutation` events.
//! - `resume`: registration order and resume.
//! - `backpressure`: bounded queues and cut-off.
//! - `lifecycle`: an idle tailer, delete and re-create, a lagging node.
//! - `tailer`: wake-ups, a lost `LISTEN` session, a log gap, two nodes.
//! - `histories`: concurrent writers on two nodes, one chain per document.
//! - `read_access`: `ReadAccess::Granted` across query, doc, listen, history (M5-F1).

mod backpressure;
mod changes;
mod events;
mod fixture;
mod histories;
mod lifecycle;
mod presence;
mod read_access;
mod resume;
mod tailer;
