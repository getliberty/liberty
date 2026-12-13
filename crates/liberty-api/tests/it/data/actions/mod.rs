//! `/data/actions` over a real database (plan task W6b).
//!
//! - `hosted`: the answers recorded from the hosted API (oracle fixtures).
//! - `hosted_texts`: the wrong-id and both-target-ids refusals, worded as hosted.
//! - `operations`: each document and version action, as Studio sends it.
//! - `refusals`: each error shape, the API versions and admission.
//! - `m5_refusals`: M5 release/variant mixing, version gates, and decode refusals.
//! - `releases`: M5-R3 content release actions, limits, unarchive, queries, and listen.
//! - `variants`: M5-V2 content variant actions and `sanity::partOfVariant` queries.
//! - `support`: the requests the tests share.

mod hosted;
mod hosted_texts;
mod m5_refusals;
mod operations;
mod refusals;
mod releases;
mod support;
mod variants;
