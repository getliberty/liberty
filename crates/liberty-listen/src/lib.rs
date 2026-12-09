//! Listen fan-out (`/data/listen`): one tailer per
//! dataset with listeners on this node reads the sequenced log, matches
//! each transaction against the listeners' filters once per filter group,
//! and queues it for each subscriber it concerns; each subscriber's stream
//! expands its queue into `mutation` events built from shared bytes.
//!
//! # API
//!
//! - [`Hub`]: the node's listeners; [`Hub::subscribe`] returns a
//!   [`Subscription`], a stream of [`Frame`]s that opened as [`Opening`]
//!   and may end with an [`End`].
//! - [`ListenerSpec`]: a compiled [`ListenFilter`], what the listener may
//!   see ([`Visible`]) and the parts of its events ([`EventShape`]).
//! - [`ResumeToken`]: a client's last event id; [`ListenError`] why a
//!   subscription could not start.
//!
//! # Modules
//!
//! - `hub`: [`Hub`], tailer lifecycle and the subscribe protocol.
//! - `spec`: what a listener asked for.
//! - `filter`: compiled filters, their index class and transitions.
//! - `event`: decoded transactions, bodies, encoded events, tokens.
//! - `core`: the sans-IO dataset core (subscribers, index, delivery).
//! - `tail`: the tailer task, the node's wake-up session, bodies.
//! - `subscribe`: the subscription stream and the resume backfill.
//! - `presence`: Studio live presence rooms, zero-copy fan-out, RAII session
//!   guards and cross-node PostgreSQL `LISTEN`/`NOTIFY` transport.
//! - `error`: [`ListenError`], [`End`], [`CutOff`], [`FilterFailure`],
//!   [`InterruptReason`], [`HaltReason`].
//!
//! # Invariants
//!
//! - The log (`txn_seq`, `seq > cursor`) is the truth; `NOTIFY` carries
//!   only a dataset id as a wake-up hint, and a safety poll
//!   (`ListenLimits::tailer_poll`) covers lost ones. No logical
//!   replication slots.
//! - Per dataset, events follow `seq` order, and within a transaction the
//!   log's document order, on every node; a subscriber gets whole
//!   transactions, never part of one, with no gap while connected.
//! - Each filter group is tested once per changed document; each event
//!   part is encoded at most once per (transaction, document) and shared.
//! - Every subscriber's queue is bounded (transactions and bytes, and the
//!   node's bytes); a subscriber out of room is cut off ([`End::Lagged`]),
//!   never buffered without bound and never sent `disconnect`.
//! - This crate does not frame SSE: [`Frame`] carries the `data` chunks.
//!
//! # Testing
//!
//! `cargo nextest run -p liberty-listen` (the integration tests need
//! this checkout's test Postgres, started by nextest's setup script).
//! Human review: concurrency, the resume protocol, read access.

#![warn(missing_docs)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod core;
mod error;
mod event;
mod filter;
mod hub;
mod presence;
mod spec;
mod subscribe;
mod tail;

pub use error::{CutOff, End, FilterFailure, HaltReason, InterruptReason, ListenError};
pub use event::{Frame, ResumeToken};
pub use filter::ListenFilter;
pub use hub::Hub;
pub use presence::{
    InboundDeliver, LocalPresenceTransport, PgNotifyPresenceTransport, PresenceError, PresenceHub,
    PresenceRecv, PresenceSession, PresenceStats, PresenceSubscription, PresenceTransport,
    PublishFuture,
};
pub use spec::{EventShape, ListenerSpec, Visible};
pub use subscribe::{Opening, Subscription};
