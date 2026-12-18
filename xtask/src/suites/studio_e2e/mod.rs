//! Sanity's Studio e2e Playwright suite (`sanity-io/sanity`, `e2e/`) the `e2e`
//! stage, run unmodified against Liberty through the interception harness.
//!
//! - `harness`: the interception harness for one Studio e2e session.
//! - `repository_lock`: one Studio e2e run per repository.
//! - `playwright`: the two Playwright invocations of a session, through this checkout's overlay
//!   config.
//! - `results`: playwright's JSON report turned into the referee's cases.
//! - `run`: listing and running the unmodified Studio e2e suite through the interception harness.
//! - `server`: the Liberty the suite runs against.
//! - `source`: the `Suite` implementation of the Studio e2e suite.
//! - `steps`: the bounded steps of a session and the Node CLIs they start.
//! - `studio_build`: the built Studio the suite runs against, as upstream CI runs it.
//! - `roles`: the Liberty-owned Studio role checks.

mod harness;
mod playwright;
mod repository_lock;
mod results;
mod roles;
mod run;
mod server;
mod source;
mod steps;
mod studio_build;

pub(crate) use roles::StudioRoles;
pub use source::StudioE2e;

// Shared with `cargo xtask dev` and the `@sanity/client` integration suite,
// which run Node through the same interception harness.
pub(in crate::suites) use harness::{Options, start_proxy};
pub(crate) use repository_lock::studio_e2e_lock;
