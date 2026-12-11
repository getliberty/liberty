//! The one place that turns failures into Sanity-shaped error responses.
//!
//! Each [`ApiError`] variant maps onto a row of the wire error table
//! ([`ErrorCode`]), which fixes its status, its body shape (Content Lake
//! envelope or Boom) and its `error.type`. This module only fills in the
//! texts and fields.
//!
//! - [`asset`]: the asset failures clients are told about.
//! - [`auth`]: the one mapping of credential and access refusals.
//! - [`internal`]: what a 500 is, as data (wiring bugs, failures).
//! - [`kind`]: the error type, its kinds and their table rows.
//! - [`map`]: the one mapping of each crate's error into it.
//! - [`body`]: the response bodies (HTTP and listener `channelError`).
//! - [`write`]: why one document write was refused, as the hosted API types it.

mod asset;
mod auth;
mod body;
pub(crate) use body::retry_after_value;
mod internal;
mod kind;
mod map;
#[cfg(test)]
mod tests;
mod write;

pub use asset::AssetRefusal;
pub use internal::InternalKind;
pub(crate) use internal::{RequiredExtension, Wiring};
pub use kind::{ApiError, BadRequestKind, NotFoundKind};
pub use write::{WriteFailure, WriteFailureKind};
