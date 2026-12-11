//! Liberty's MCP server: the management commands of `liberty-manage` as MCP
//! tools, for agents.
//!
//! # Architecture
//! A thin adapter over the official Rust MCP SDK (`rmcp`, without its tool
//! macros). The tool list, each tool's schemas and annotations are generated
//! once at startup from the `liberty-manage` catalog (`tools/`), and every
//! call runs through the management pipeline behind the [`Gateway`] port,
//! so this crate implements no command behaviour.
//!
//! - `tools/`: the catalog rows offered over MCP as tools (name `cors.add` →
//!   `cors_add`; input schema plus `dry_run` on writes; output schema the
//!   reply envelope; annotations from the effect).
//! - `server.rs`: rmcp's `ServerHandler` over the table.
//! - `call.rs`: one `tools/call`; `confirm/`: a person confirms a
//!   destructive call, inline on a session or by a sealed round trip
//!   (2026-07-28); `reply.rs`: envelope, untrusted-data boundary, size cap
//!   and the error mapping.
//! - `gateway.rs`: [`Gateway`] and [`ManageGateway`]; `auth.rs`:
//!   [`BearerToken`] and the [`Authenticator`] port; `principal.rs`: who a
//!   call runs as (the connection's token, or each HTTP request's caller).
//! - `transport/`: [`serve_stdio`] and [`streamable_http`] (a tower service
//!   with its bearer layer; the server binary mounts it, plan task MV3).
//!
//! ## Invariants
//! - The tool list is the configured subset of MCP rows in catalog order, identical
//!   for every caller and never changed at run time; no tenant text is in it.
//! - A command not offered over MCP has no tool; calling its name answers
//!   the same bytes as any unknown name and never reaches the gateway.
//! - [`DiscoveryScope`] restricts reads before dispatch. [`ManageGateway`]
//!   forwards each caller's resolved memberships once per call.
//! - Every call authenticates its token again; stdio needs a token and is
//!   never the local operator; every HTTP request presents a bearer token
//!   (401 otherwise), a foreign `Origin` or `Host` is refused (403), no
//!   service is built with an empty host list, and HTTP keeps no sessions.
//! - A destructive apply runs only with an id a person typed through
//!   elicitation; a client that cannot elicit gets a tool error and nothing
//!   runs. The pipeline re-checks it; the model cannot supply `confirm`. A
//!   round trip's state is signed and bound to the token, the tool and the
//!   arguments, and expires after `McpLimits::confirm_ttl`. A confirmation
//!   carries the row it was asked about, so a replay deletes nothing new.
//!   A confirmed delete costs two destructive-quota units (one limiter, the
//!   pipeline's).
//! - Results are wrapped in a per-reply untrusted-data boundary; errors
//!   never echo input; arguments and results are never logged (rmcp logs
//!   them at `debug`, and peer text at `info`: a process serving MCP holds
//!   `rmcp` at [`RMCP_LOG_CEILING`], off).
//!
//! ## API boundary
//! Public: [`TOKEN_ENV`], [`DiscoveryScope`], [`McpServer`], [`McpConfig`], [`RequestStateKey`], [`Gateway`],
//! [`CommandCall`], [`ManageGateway`], [`Authenticator`], [`AuthFailure`],
//! [`BearerToken`], [`serve_stdio`], [`streamable_http`], [`HttpConfig`],
//! [`McpHttpService`], [`HttpResponse`], [`RMCP_LOG_CEILING`], [`Error`],
//! [`Result`] (decisions `mgmt-mcp-adapter`, `mcp-http-and-round-trip`). Consumers (planned):
//! `server` (MV3), `testkit` (MQ4).
//!
//! ## Testing
//! Narrowest loop: `cargo nextest run -p liberty-mcp -E 'test(<name>)'`.
//! Tests drive the server with an in-memory rmcp client and a fake gateway.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod auth;
mod call;
mod confirm;
mod error;
mod gateway;
mod principal;
mod reply;
mod server;
mod tools;
mod transport;

pub use auth::{AuthFailure, Authenticator, BearerToken, TOKEN_ENV};
pub use confirm::RequestStateKey;
pub use error::{Error, Result};
pub use gateway::{CommandCall, Gateway, ManageGateway};
pub use server::{DiscoveryScope, McpConfig, McpServer, RMCP_LOG_CEILING};
pub use transport::{HttpConfig, HttpResponse, McpHttpService, serve_stdio, streamable_http};
