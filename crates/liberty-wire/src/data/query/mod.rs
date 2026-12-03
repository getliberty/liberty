//! The query family: `GET|POST /v{v}/data/query/{dataset}`.
//!
//! ## Modules
//!
//! - `params`: the URL parameters ([`QueryParams`], [`Explain`], [`CacheMode`]).
//! - `body`: the POST body and the response ([`QueryRequest`], [`QueryResponse`]).
//! - `source_map`: Content Source Map (`resultSourceMap`) request mode and response DTOs.

mod body;
mod params;
mod source_map;

pub use body::{QueryRequest, QueryResponse};
pub use params::{CacheMode, Explain, QueryParams};
pub use source_map::{
    ContentSourceMap, ResultSourceMapMode, SourceMapDocument, SourceMapMapping, SourceMapSource,
};
