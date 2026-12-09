//! Subscriptions: a listener's stream, and the backfill of a resume.
//!
//! - `subscription`: [`Subscription`] and how it opened ([`Opening`]).
//! - `resume`: the backfill from the log.

pub(crate) mod resume;
mod subscription;

pub use subscription::{Opening, Subscription};
pub(crate) use subscription::{Registration, Source};
