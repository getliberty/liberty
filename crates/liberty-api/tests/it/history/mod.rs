//! The history endpoints over a real database, the log written through
//! `/data/mutate` as clients write it. Human review: access.
//!
//! - `transactions`: the NDJSON stream, its parameters and its errors.
//! - `reads`: events and documents at a revision or `lastRevision`; who may read history.
//! - `retention`: `createSquashed` streaming and beyond-retention absence over HTTP.
//! - `m5`: release schedule/unschedule events and history grant 403.
//! - `release_events`: `/data/history/{ds}/events/releases/{id}` lifecycle, paging and grants.
//! - `slots`: a slow reader and the pool's reserve.
//! - `support`: the lake and helpers they share.

mod m5;
mod reads;
mod release_events;
mod retention;
mod slots;
mod support;
mod transactions;
