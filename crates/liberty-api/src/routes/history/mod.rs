//! The history endpoint family (M2 task W13 owns this directory): the
//! transaction log, documents at a revision and document events, read
//! from the sequenced log (`liberty_store`'s history reads). Every
//! endpoint needs the `history` permission (human review: access).
//!
//! # Modules
//!
//! - `endpoints`: the family's `EndpointSpec` rows.
//! - `request`: what every endpoint settles first (permission, dataset,
//!   read access, ids).
//! - `transactions`: the transactions stream; `ndjson`: its lines, and the
//!   NDJSON framing the export stream shares.
//! - `documents`: documents at a revision.
//! - `events`: a document's lifecycle events.
//! - `release_events`: a release's activity events.

mod documents;
mod endpoints;
mod events;
mod ndjson;
mod release_events;
mod request;
mod transactions;

pub(crate) use endpoints::ENDPOINTS;
pub(crate) use ndjson::{close_page, ndjson_response};
