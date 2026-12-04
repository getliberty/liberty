//! Provenance-tracking IR evaluator for Content Source Map generation.
//!
//! - `dispatch`: entry point, scopes, IR dispatch, `coalesce`, `select`, `Shared`.
//! - `object`: array literals, object literals and splats (`O(K)`).
//! - `pipe`: `order()` and `score()` with provenance preservation.
//! - `stream`: streaming `(Value, Provenance)` pipelines and `->` batching.
//! - `traverse`: value-mode attribute/element/slice/projection/deref links.

mod dispatch;
mod object;
mod pipe;
mod stream;
mod traverse;

pub(crate) use dispatch::run;
