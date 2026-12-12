//! Authorized GROQ execution for dataset reads. The HTTP adapter (`handler`)
//! decodes `request`, adds `sync_tags`, and applies `cache_headers`. GraphQL
//! supplies compiled GROQ with its own perspective and dialect. Both use the
//! same grants, snapshot, identity, query slots and result memory.
//! - `execute`: open the authorized source and evaluate within the query budget.
//! - `cache_headers`: pure fail-closed CDN caching headers (`Cache-Control`,
//!   `Vary`, `Cache-Tag`, `Surrogate-Key`).

mod cache_headers;
mod execute;
mod handler;
mod request;
pub(super) mod sync_tags;

pub(in crate::routes) use execute::{Answer, DatasetQuery, QueryEnv, eval_context};
pub(super) use handler::{ENDPOINT, PROJECT_PATH_ENDPOINT};
pub(in crate::routes) use request::QueryInput;
