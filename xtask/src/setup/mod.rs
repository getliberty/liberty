//! `cargo xtask setup`: installs the local services, tools and upstream
//! checkouts the ladder needs. Every step checks first and is skipped when it
//! is already satisfied, so running setup twice is cheap. Tools installed per
//! user (`typos`, `cargo-shear`, `sccache`) are found by one resolver (`user_tools`) and
//! only reported, with how to install them; the compile cache is reported
//! here and at the start of every `verify`.
//!
//! `cargo xtask dev` reuses the services part: [`services_up`], [`psql`] and
//! [`report_postgres_config`].
//!
//! - `command`: runs every step in order and reports each one.
//! - `dev_password`: the dev Postgres password: created before the services start, rotated
//!   on request.
//! - `node`: the Node side of the upstream suites: the pinned pnpm, a checkout's dependencies and
//!   package build, and Playwright's Chromium.
//! - `pg_config`: whether the running dev PostgreSQL runs with `deploy/dev/postgres.conf`.
//! - `pinned`: cargo-installed tools at the version `.config/tools.toml` pins, in `vendor/.tools`.
//! - `services`: the local services of `deploy/dev/compose.yaml` (PostgreSQL and `RustFS`).
//! - `sources`: fetching every upstream suite pinned in `conformance/upstream.toml`.
//! - `sqlx_cli`: sqlx-cli in `vendor/.tools`, at the version of the `sqlx` crate in `Cargo.lock`
//!   (its one home).
//! - `user_tools`: tools installed per user, not by setup.

mod command;
mod dev_password;
mod node;
mod pg_config;
mod pinned;
mod services;
mod sources;
mod sqlx_cli;
mod user_tools;

pub use command::{Args, report_postgres_config, run, services_up};
pub(crate) use command::{Step, suite_dependencies};
pub(crate) use dev_password::demo_password;
pub(crate) use node::{PREVIEW_IFRAME_DIST, ensure_preview_iframe_build};
pub(crate) use pinned::{CARGO_MUTANTS, JSCPD, installed as installed_tool};
pub use services::psql;
pub(crate) use user_tools::{SHEAR, TYPOS, find as find_tool, status_line as compile_cache_status};
