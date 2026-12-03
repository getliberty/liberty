//! GROQ: lexer, parser, AST, evaluator, functions and the planner that turns queries into backend-neutral plans.
//!
//! `parse` = syntax + lowering to the evaluation IR + every validation that
//! does not depend on parameters; `evaluate` = parameter binding + a
//! synchronous tree walk over documents from a [`DocumentSource`]. The crate
//! does no I/O and reads no clock: time, identity and limits come in through
//! [`EvalContext`].
//!
//! Two GROQ dialects: GROQ 1.x and legacy GROQ `0.1`, which old API
//! versions are served ([`GroqVersion`], chosen once per query in
//! [`ParseOptions`]). The parser and the lowering pick each legacy rule
//! next to the modern one it replaces; evaluation only runs what lowering chose.

//! ## Modules
//!
//! The pipeline runs `syntax` → `lower` → `ir` → `eval` (with `functions`, `pipe`,
//! `semantics`, `source` and `value` under it), entered through `query`.
//!
//! - `syntax`: spans, tokens, lexer, surface AST and parser (a port of groq-js).
//! - `lower`: surface AST to IR: name resolution, validation, folding, inlining.
//! - `ir`: the evaluation IR and the function table (a new function is a row there).
//! - `eval`: the synchronous evaluator over the IR; `EvalContext` and deadlines.
//! - `functions`: built-in functions, one file per namespace behind one `Library`.
//! - `pipe`: `order()` and `score()`, the only places that materialise an array.
//! - `semantics`: operator semantics (arithmetic, comparison, ordering, `match`).
//! - `source`: the `DocumentSource` contract, pushdown requests and the memory source.
//! - `source_map`: Content Source Map (`resultSourceMap`) provenance evaluation over the IR.
//! - `value`: the runtime value model (`Value`, `Object`, `DateTime`, its JSON text);
//!   number text is `liberty_value::NumberText`, the one home.
//! - `delta`: testing one changed document (`Mode::Delta`): `DeltaPredicate`
//!   and `DeltaContext`, shared by listener filters and webhook rules.
//! - `query`: the public entry points, `parse` once and `evaluate` many times,
//!   and `QueryCache`, which keeps compiled queries for reuse across requests.
//! - `error`: the error types the engine reports.
//!
//! Where new code goes: a GROQ function in `ir` plus `functions/<namespace>`; an
//! operator in `semantics` plus its lowering in `lower`; an IR node in `ir`, its
//! lowering in `lower` and its evaluation in `eval`.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod delta;
mod error;
mod eval;
mod functions;
mod ir;
mod lower;
mod pipe;
mod query;
mod semantics;
mod source;
mod source_map;
mod syntax;
mod value;

pub use delta::{DeltaContext, DeltaPredicate};
pub use error::{Error, Invariant, LimitExceeded, ParseKind, RuntimeKind, ValidationKind};
pub use eval::{Caller, CancelOnDrop, Cutoff, Deadline, EvalContext, SanityScope};
pub use ir::{Arity, DocumentReads};
pub use query::{
    EvalReport, GroqVersion, Indexing, InlineLimits, Mode, Params, ParseOptions, Query, QueryCache,
    SPEC_VERSION, Sharing, evaluate, evaluate_at, evaluate_reported, evaluate_with_source_map,
    evaluate_with_source_map_reported, parse, parse_in, parse_with,
};
pub use semantics::{
    BinaryOp, Direction, LogicOp, MatchPattern, RangeEnd, UnaryOp, binary, equal, in_range,
    logical, partial_compare, short_circuit, total_compare, unary,
};
pub use source::{
    AttrPath, CompareOp, Constraint, DocumentSource, Guarantee, MemorySource, OrderKey, Probe,
    Refused, Residual, Scalar, Scan, ScanRequest, Slice, SourceError,
};
pub use source_map::{
    SourceMap, SourceMapDocument, SourceMapMapping, SourceMapMode, SourceMapSource,
};
pub use syntax::{is_plain_identifier, write_string_literal};
pub use value::{Container, DateTime, Key, Object, PathPattern, Value};
