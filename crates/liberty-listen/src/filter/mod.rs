//! Listener filters: compiled once per project (by the caller, through the
//! process's `QueryCache`), tested per changed document.
//!
//! - `compile`: [`ListenFilter`].
//! - `class`: its index class ([`FilterClass`]).
//! - `transition`: whether a change appears, updates or disappears.

mod class;
pub(crate) mod compile;
mod transition;

pub(crate) use class::FilterClass;
pub use compile::ListenFilter;
pub(crate) use transition::transition;
