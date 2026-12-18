//! Recording: `@sanity/client`'s mocked tests run once with a recorder
//! added (`recorder`, through a generated wrapper config: no upstream file
//! is edited); `run` makes and caches the NDJSON, `fixture` reads it into
//! typed requests, `canned` types each request's canned answer and `twins`
//! marks the canned errors the recording itself contradicts.
//!
//! - `canned`: the answer a mocked test gave a request, typed: what the verdict may compare
//!   (`replay/verdict.rs`) is decided from this alone.
//! - `fixture`: the recorded requests as typed fixtures.
//! - `recorder`: the request recorder.
//! - `run`: running the mocked tests with the recorder in place.
//! - `twins`: evidence that a canned error is made up.

pub(in crate::suites::client_unit) mod canned;
pub(in crate::suites::client_unit) mod fixture;
mod recorder;
mod run;
mod twins;

pub(in crate::suites::client_unit) use run::{SUITE_ID, recording};
