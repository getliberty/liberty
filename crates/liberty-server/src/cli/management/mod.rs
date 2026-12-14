//! Dedicated management transports.
//! - `console`: isolated admin console API.
//! - `dataset`: `liberty dataset fork`, instant and time-travel dataset forking (`dataset.fork`).
//! - `listener`: bounded loopback serving behind a TLS proxy.
//! - `mcp`: MCP discovery over stdio or HTTP.
//! - `hooks`: `liberty hook allow-network`, the webhook network allowlist.
//! - `instance`: `liberty admin bootstrap` and `liberty audit prune`.
//! - `keys`: `liberty key`, the key-encryption keys that seal webhook
//!   secrets.
//! - `operator`: the local operator's calls from `liberty user`,
//!   `liberty member`, `liberty org`, `liberty token`,
//!   `liberty project`, `liberty admin`, `liberty audit`,
//!   `liberty key` and `liberty hook`.
//! - `org`: `liberty org`, people's organization roles.
//! - `project`: `liberty project create`, the operator's one way to create
//!   a project in an organization (`project.create`).

pub(crate) mod console;
pub(crate) mod dataset;
pub(crate) mod hooks;
pub(crate) mod instance;
pub(crate) mod keys;
mod listener;
pub(crate) mod mcp;
pub(crate) mod operator;
pub(crate) mod org;
pub(crate) mod project;
