//! Testing one changed document (`Mode::Delta`): the one evaluation
//! listener filters and webhook rules share (decision
//! `2026-12-18-one-change-model`).
//!
//! - `predicate`: [`DeltaPredicate`], a filter as a selection (`*[P]`,
//!   listeners) or an expression (`P` at `@`, webhook rules), tested on
//!   one document.
//! - `context`: [`DeltaContext`], the one builder of a change's
//!   evaluation context (parameters, limits, deadline, the transaction's
//!   time, `before()` and `after()`).

mod context;
mod predicate;

pub use context::DeltaContext;
pub use predicate::DeltaPredicate;
