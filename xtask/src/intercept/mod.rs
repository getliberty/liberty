//! The interception harness: redirects unmodified upstream suites to Liberty over TLS.
//!
//! Clients keep using Sanity's hosts ([`INTERCEPT_SUFFIXES`]). Chromium maps
//! them to the proxy with resolver rules and trusts the test CA by SPKI
//! (the generated Playwright overlay); Node maps them with a generated DNS
//! shim and trusts the CA through `NODE_EXTRA_CA_CERTS`. The proxy
//! terminates TLS and forwards to Liberty, keeping the original `Host`.
//!
//! - `command`: runs the interception harness.
//! - `generate`: files the interception harness generates for the non-Rust test runners: the Node
//!   DNS shim and the Playwright config overlay.
//! - `hosts`: the hosts the interception harness intercepts.
//! - `layout`: where the interception harness keeps its files in the workspace.
//! - `node_env`: the environment of a Node process that runs inside the interception harness.
//! - `preview`: static file serving for the vendored upstream Presentation preview iframe.
//! - `proxy`: the TLS-terminating proxy.
//! - `refusals`: what a run's refused hosts mean for the stage: refused-inert hosts
//!   (`HostPolicy::RefusedInert`) are expected, every other refusal fails it.
//! - `test_ca`: the harness's certificate authority.

mod command;
mod generate;
mod hosts;
mod layout;
mod node_env;
mod preview;
mod proxy;
mod refusals;
mod test_ca;

pub use command::{Args, run};
pub use generate::{
    PROXY_PORT_ENV, REFUSED_LOG_ENV, js_literal, node_options, write_dns_shim, write_generated,
    write_playwright_overlay,
};
pub(crate) use hosts::served_suffixes;
pub use hosts::{
    HostPolicy, INTERCEPT_CDN_HOSTS, INTERCEPT_SUFFIXES, InterceptedHost, PREVIEW_HOST,
    SANITY_OWNED_SUFFIXES, is_preview_host, refused, within,
};
pub use layout::{E2eSession, e2e_artifacts_dir, e2e_results_path, intercept_dir};
pub use node_env::{NodeEnv, PROXY_VARS, Proxying, apply_env, apply_env_with, node_env};
pub(crate) use proxy::start_session_proxy;
pub use proxy::{ProxyConfig, ProxyHandle, RefusedHosts, start_proxy};
pub use refusals::{ExpectedRefusal, Refusals};
pub use test_ca::{CA_CERT_FILE, TestCa, load_or_create_ca};
