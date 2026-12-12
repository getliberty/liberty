//! The data endpoint family: its table and one module per endpoint, plus
//! the query engine adapter (`engine`) query and listen share.
//!
//! # Modules
//!
//! - `endpoints`: the family's `EndpointSpec` rows.
//! - `query`: `/data/query` and what its request asks for.
//! - `doc`: `/data/doc` and the ids it asks for.
//! - `export`: `/data/export` streaming NDJSON dataset export.
//! - `listen`, `live`: the listener and Live Content API streams.
//! - `mutate`, `actions`: the write endpoints; `commit`: the write gate,
//!   admission, body parsing and failure answers they share.
//! - `ping`: reachability of the API and of a dataset.
//! - `references`: `/data/references/{dataset}/documents/{id}/to`.
//! - `engine`: the query engine adapter: the `ExplainedSource` port and its
//!   adapters, the blocking run under a query slot with cancel and cutoff,
//!   and `GroqError` to `ApiError`.
//! - `content`: bounded, selected-project read operations for non-HTTP clients.

mod actions;
pub(in crate::routes) mod commit;
mod content;
mod doc;
mod endpoints;
pub(crate) mod engine;
pub(crate) mod explain_gate;
mod export;
pub(in crate::routes) mod listen;
mod live;
mod mutate;
mod ping;
pub(in crate::routes) mod query;
mod references;

pub use content::{ProjectQuery, ProjectReads};
pub(crate) use endpoints::ENDPOINTS;

#[cfg(feature = "testing")]
pub use listen::frame_mutation;
