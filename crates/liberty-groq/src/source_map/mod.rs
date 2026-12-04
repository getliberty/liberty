//! Content Source Map (`resultSourceMap`) evaluation over the lowered GROQ IR.
//!
//! Normal [`evaluate`](crate::evaluate) calls never enter this module and pay
//! zero provenance overhead. When a caller asks for a source map,
//! [`evaluate_with_source_map`](crate::evaluate_with_source_map) runs a
//! provenance-tracking walk over the same IR, delegating pure expressions,
//! filter predicates, `->` batching, `order()`/`score()` and pushed-down
//! document scans to the normal evaluator under the same [`QueryLimits`](liberty_core::QueryLimits).
//!
//! - `model`: public source-map types and `O(1)` structurally shared provenance.
//! - `json_path`: budgeted `JSONPath` formatting and final map compaction.
//! - `eval`: provenance-tracking IR evaluator (dispatch, objects, pipes, streaming, traversal).

mod eval;
mod json_path;
mod model;

#[cfg(test)]
mod tests;

pub(crate) use eval::run;
pub use model::{SourceMap, SourceMapDocument, SourceMapMapping, SourceMapMode, SourceMapSource};
