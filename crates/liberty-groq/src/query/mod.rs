//! The public entry points: parse once, evaluate many times.
//!
//! # Modules
//!
//! - `options`: what a parse depends on ([`ParseOptions`], [`Mode`],
//!   [`GroqVersion`], the lowering switches).
//! - `parsed`: [`Query`] and the parse entry points.
//! - `cache`: [`QueryCache`], compiled queries kept for reuse across
//!   requests.
//! - `evaluate`: the evaluate entry points.

mod cache;
mod evaluate;
mod options;
mod parsed;

pub use cache::QueryCache;
pub use evaluate::{
    EvalReport, evaluate, evaluate_at, evaluate_reported, evaluate_with_source_map,
    evaluate_with_source_map_reported,
};
pub use options::{
    GroqVersion, Indexing, InlineLimits, Mode, Params, ParseOptions, SPEC_VERSION, Sharing,
};
pub use parsed::{Query, parse, parse_in, parse_with};
