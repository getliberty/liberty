//! `client-integration` (client-integration stage): `@sanity/client`'s live
//! integration tests (`test/integration/`), run unmodified against Liberty
//! through the interception harness, so nothing reaches Sanity's service.
//!
//! `run` starts Liberty in process (the `client-unit` server), the TLS
//! proxy and the Node DNS shim, and runs vitest; `cases` turns its listing
//! and JSON report into cases; `groups` places each test in a milestone.
//!
//! - `cases`: the suite's cases (from `vitest list --json`) and their results (from vitest's JSON
//!   reporter).
//! - `groups`: which features each integration test needs, by test file (a test-level row overrides
//!   its file's).
//! - `run`: listing and running the integration tests.
//! - `source`: the `Suite` implementation of `client-integration`.

mod cases;
mod groups;
mod run;
mod source;

pub use source::ClientIntegration;
use source::SUITE_ID;
