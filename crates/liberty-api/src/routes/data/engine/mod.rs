//! The query port of the data endpoints: compile a GROQ query (mapping
//! parse errors to `queryParseError` with UTF-16 offsets) and evaluate it
//! against any [`ExplainedSource`], both in `spawn_blocking`, under shared
//! query slots and the request deadline. Compiling runs on the same budget
//! as evaluation (`liberty_groq::parse_in`), never on an async worker.
//!
//! One queue (HARDEN-1): take a query slot (until deadline: 504), compile
//! (cache first), and only if `Query::reads_documents()` open the source on
//! the async side (one pooled connection; none free is 503, deadline first
//! is 504) before evaluating in `spawn_blocking`. Parse errors and constants
//! only check dataset existence (`Documents`: unknown dataset is 404).
//!
//! `/data/query`, GraphQL and listen depend on this port only.
//!
//! Cancellation and memory (SEC-1): evaluation and serialization stop at the
//! request deadline; results are serialized directly into JSON bytes capped
//! at `QueryLimits::memory.output` and held in `admission::result_memory`
//! until the response body drops (`response`).
//!
//! # Modules
//!
//! - `compile`: `Compile`, the compiled-query cache first, `compiled`.
//! - `documents`: `Documents`, opened only for queries that read documents.
//! - `encode`: `EncodeOutcome`, `EncodeError`, `EncodedEval`, `default_encode`.
//! - `failure`: a groq error of one query as an `ApiError`.
//! - `port`: `ExplainedSource`, `EvalInput`, `evaluate`.
//! - `response`: `/data/query` and `/data/doc` response bodies.
//! - `slot`: query slot, `spawn_blocking`, cancel and cutoff.
//! - `source_map`: wire conversion and output-byte accounting for source maps.

mod compile;
mod documents;
mod encode;
mod failure;
mod port;
mod response;
mod slot;
mod source_map;

pub(crate) use compile::{Compile, compiled};
pub(crate) use documents::Documents;
pub(crate) use encode::{
    EncodeError, EncodeOutcome, EncodedEval, default_encode, format_explain, unwrap_default_encoded,
};
pub(crate) use failure::query_error;
pub(crate) use port::{EvalInput, Evaluated, evaluate};
pub(crate) use response::{query_response, whole_json_response};
