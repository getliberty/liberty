//! The GraphQL endpoint family: deploy, validate, list, undeploy, HEAD
//! generation headers and query execution over the dataset read path.
//!
//! # Modules
//!
//! - `endpoints`: the family's `EndpointSpec` rows.
//! - `apis`: `/apis/graphql` management routes (list, HEAD, validate, deploy,
//!   undeploy; the changes run their management commands).
//! - `execute`: `/graphql/{dataset}/{tag}` query execution and HEAD headers.
//! - `request`: parsing POST/GET GraphQL execution inputs and perspective rules.
//! - `response`: `query_slots`-gated shaping and `ResultMemory`-bounded responses.
//! - `cache`: compile-once / run-many bounded schema and operation caches.

mod apis;
mod cache;
mod endpoints;
mod execute;
mod request;
mod response;

pub(crate) use cache::GraphqlSchemaCache;
pub(crate) use endpoints::ENDPOINTS;
