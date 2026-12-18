//! Files the interception harness generates for the non-Rust test runners: the Node DNS
//! shim and the Playwright config overlay.
//!
//! - `dns_shim`: the Node `--import` DNS shim: resolves the intercepted domains to loopback so
//!   unmodified Node clients (e.g.
//! - `file`: writing generated files, each marked as generated: the harness files here and the
//!   other runners' generated configs (e.g.
//! - `playwright_overlay`: the Playwright config overlay: runs the upstream Studio e2e config
//!   unchanged but chromium-only.

mod dns_shim;
mod file;
mod playwright_overlay;

pub use dns_shim::{PROXY_PORT_ENV, REFUSED_LOG_ENV, node_options, write_dns_shim};
pub use file::{js_literal, write_generated};
pub use playwright_overlay::write_playwright_overlay;
