//! Matching paths against JSON values.
//!
//! Ported from `@sanity/mutator` 6.26.0, MIT; see `THIRD-PARTY-NOTICES`.

mod constraint;
pub(crate) mod descender;
pub(crate) mod engine;
pub(crate) mod expression;
mod extract;
pub(crate) mod probe;
pub(crate) mod start;
mod targets;

pub use extract::{PathSegment, extract, extract_with_path};
