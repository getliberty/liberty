//! `client-unit` (contract stage): the requests `@sanity/client`'s own mocked
//! tests send, replayed against Liberty.
//!
//! `record` runs the pinned tests once with an added vitest setup file (no
//! upstream file is edited) and reads the NDJSON into typed requests;
//! `route` places each request in the API (and so in a milestone, through
//! `milestone`, the one feature table); `replay` sends every test's
//! requests, in order and on scratch projects of their own, to an
//! in-process Liberty (`crate::harness`) and judges the answers. `vitest` and `milestone` are
//! shared with `client-integration`.
//!
//! - `milestone`: the one table from an `@sanity/client` feature to the milestone that delivers it
//!   (`docs/roadmap.md`).
//! - `not_compared`: the requests whose canned answer the verdict did not compare, counted by
//!   reason and listed.
//! - `record`: recording what `@sanity/client`'s mocked tests send.
//! - `replay`: replaying the recorded requests against Liberty.
//! - `route`: which part of the API a recorded request addresses.
//! - `source`: the `Suite` implementation of `client-unit`.
//! - `unpassable`: the requests the hosted API itself refuses, by the oracle fixture that shows it.
//! - `vitest`: running vitest in a `sanity-io/client` checkout inside the interception harness,
//!   shared by `client-unit` (recording) and `client-integration` (the live run).

pub(in crate::suites) mod milestone;
mod not_compared;
mod record;
mod replay;
mod route;
mod source;
mod unpassable;
pub(in crate::suites) mod vitest;

pub use source::ClientUnit;
