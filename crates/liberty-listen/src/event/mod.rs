//! Events: a sequenced transaction decoded once, its bodies, and its
//! `mutation` events encoded from shared parts.
//!
//! - `decoded`: `DecodedTxn`, `DecodedDoc` (one per node per transaction):
//!   the store's change model with each document's event parts.
//! - `encode`: the shared parts and the per-listener tail of an event.
//! - `frame`: [`Frame`], an event as the endpoint writes it.
//! - `token`: [`ResumeToken`], an event id to resume after.

pub(crate) mod decoded;
pub(crate) mod encode;
mod frame;
mod token;

pub use frame::Frame;
pub use token::ResumeToken;
