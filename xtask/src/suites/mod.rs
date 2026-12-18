//! The suites of the ladder: the [`Suite`] contract every suite implements,
//! the case [`Filter`], and the registered suites pinned in `conformance/upstream.toml`.
//!
//! - `cli_smoke`: `cli-smoke` (e2e stage): Liberty-owned smoke scenarios driving the pinned
//!   `@sanity/cli` binary through the interception harness.
//! - `client_integration`: `client-integration` (client-integration stage).
//! - `client_unit`: `client-unit` (contract stage): the requests `@sanity/client`'s own mocked
//!   tests send, replayed against Liberty.
//! - `filter`: the one case selection every suite applies.
//! - `groq_suite`: the official GROQ test suite (`sanity-io/groq-test-suite`) in the `conformance`
//!   stage.
//! - `image_url`: the `image-url` suite (`@sanity/image-url`'s own expected URL outputs, read by
//!   `liberty-image`'s `CdnPath` + `TransformParams` in strict mode) in the `conformance` stage.
//! - `pool`: runs the cases of an in-process suite on a pool of worker threads, with a watchdog.
//! - `registry`: the registry of upstream suites (with what each one exercises, for `verify
//!   --affected`), and fetching a suite's pinned checkout.
//! - `studio_e2e`: Sanity's Studio e2e Playwright suite (`sanity-io/sanity`, `e2e/`) the `e2e`
//!   stage, run unmodified against Liberty through the interception harness.
//! - `suite`: the one contract every suite of the ladder implements, the context it runs in and
//!   what a run produces.

mod cli_smoke;
mod client_integration;
mod client_unit;
mod filter;
mod groq_suite;
mod image_url;
mod pool;
mod registry;
mod studio_e2e;
mod suite;

pub use cli_smoke::CliSmoke;
pub use client_integration::ClientIntegration;
pub use client_unit::ClientUnit;
pub use filter::Filter;
pub use groq_suite::GroqSuite;
pub use image_url::ImageUrl;
pub use pool::{Finished, Jobs, map_parallel, run_cases};
pub use registry::{ALL, Registered, fetch_checkout, find, ids, pinned, pinned_cases, suites};
pub use studio_e2e::StudioE2e;
pub(crate) use studio_e2e::StudioRoles;
// The environment and lock `cargo xtask dev` shares with the Studio e2e run.
pub(crate) use crate::intercept::apply_env;
pub(crate) use cli_smoke::{RunDirs, cli_env, pinned_sanity_bin, prepare_run_dirs, sanity_command};
pub(crate) use studio_e2e::studio_e2e_lock;
pub use suite::{Discovery, RunContext, Suite, SuiteRun};
