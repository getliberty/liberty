//! The one change model listeners and webhooks share (decision
//! `2026-12-18-one-change-model`): what each sequenced transaction did to
//! each document, with its bodies on either side. The consumers differ
//! only where their outputs do (the listener's transitions and SSE
//! events, the webhook worker's operations and outbox): they read the log,
//! decode it and materialize bodies here.
//!
//! - `follow`: `Store::follow_log`, a gap-free page of the log after a
//!   position, for the listener's tailer and resume and the webhook cursor.
//! - `decode`: [`ChangedTxn`], [`ChangedDoc`] and [`ChangeKind`]: a
//!   transaction decoded once, with a consumer's per-document state.
//! - `body`: [`Body`] (value, JSON text, GROQ value) and [`Bodies`].
//! - `materialize`: [`Materializer`], bodies through the [`BodyCache`]
//!   port ([`NoCache`] for the webhook worker).
//! - `error`: [`LogError`] (corrupt or transient) and [`Corruption`].
//!
//! Human review: concurrency (a consumer never moves past a corrupt
//! transaction).

mod body;
mod decode;
mod error;
mod follow;
mod materialize;

pub use body::{Bodies, Body};
pub use decode::{ChangeKind, ChangedDoc, ChangedTxn};
pub use error::{Corruption, LogError};
pub use materialize::{BodyCache, COLD_BATCH, Materializer, NoCache};
