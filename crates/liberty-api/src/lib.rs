//! The HTTP API: axum routers per endpoint family, typed extractors and
//! the single mapping from failures to Sanity-shaped error responses.
//!
//! # Architecture
//!
//! Owns the HTTP surface the Studio and `@sanity/client` talk to: routing by
//! host and path, request scope, resource bounds, error shapes and the
//! connection loop. It does not own documents (`liberty-store`), GROQ
//! (`liberty-groq`), identity (`liberty-auth`) or wire shapes
//! (`liberty-wire`); handlers call those. Entry points: [`router`] builds
//! the application from an [`AppState`]; [`serve`] serves it on a listener.
//! [`ProjectReads`] lets a standalone transport run those same authorized
//! document and GROQ operations with a direct project membership proof.
//!
//! Conventions (every handler follows them):
//!
//! - The router is `Router<Arc<AppState>>` with `.with_state`; handlers
//!   take `State<Arc<AppState>>`.
//! - Scope comes from extractors, never from raw headers or paths:
//!   [`ProjectHost`] (from the `HostTarget` the host middleware inserts),
//!   [`ApiVersion`] (route segment `{version}`) and [`DatasetName`] (route
//!   segment `{dataset}`).
//! - Handlers return `Result<_, ApiError>`; [`ApiError`] alone renders both
//!   Sanity error shapes. Response bodies are `liberty-wire` DTOs.
//! - Endpoints are rows: each family under `routes/` declares a
//!   `const ENDPOINTS: &[EndpointSpec]`;
//!   `routes/registry.rs` lists the families and builds the router. A row with
//!   `EndpointSpec::not_implemented` gets the one shared 501 handler after its
//!   `Scope` checks (host, version, dataset) pass.
//! - Request ids, tracing and CORS come from `tower-http`.
//!
//! ## Invariants
//!
//! - **Architecture Invariant:** every error response is rendered by
//!   [`ApiError`] from one row of the wire error table. (checked:
//!   `tests/it/routing.rs` envelope snapshots)
//! - **Architecture Invariant:** every route is an `EndpointSpec` row; the
//!   router is built from the rows only (`routes/registry.rs`). (review)
//! - **Architecture Invariant:** a query is compiled and evaluated only in
//!   `spawn_blocking` under a query slot and the request deadline
//!   (`routes/data/engine`). (review)
//! - **Architecture Invariant:** every connection is bounded by
//!   [`HttpLimits`](liberty_core::HttpLimits) (`serve/`). (checked:
//!   `tests/it/connection/`)
//! - **Architecture Invariant:** an [`AppState`] exists only through
//!   [`AppStateBuilder::build`], which refuses limits that break a
//!   cross-field rule (`state/rules.rs`). (checked: `state/tests.rs`)
//!
//! ## API boundary
//!
//! Public: [`router`], [`serve`], [`AppState`] (read through getters) and
//! its builder with [`AppStateError`], [`ApiError`] and its kinds,
//! the extractors' scope types, the host types, [`CorsPolicy`],
//! [`PoolPartition`], the admission gate snapshots ([`AdmissionGates`],
//! [`GateKind`], [`GateSnapshot`]), the trusted reverse proxies ([`TrustedProxies`],
//! [`TrustedProxy`], [`TrustedProxyError`]), [`DEV_PROVIDER`],
//! [`PASSWORD_PROVIDER`], [`dev_login_path`], [`PasswordLogin`],
//! [`PasswordLoginError`], the console contract ([`console_router`],
//! [`console_command_path`], [`console_write_subschemas`],
//! [`ConsoleWriteSchemas`]) and the
//! [`telemetry`] module (the recording port, [`telemetry::Telemetry`] and
//! the tenant attribution; no OpenTelemetry type). Everything else
//! is `pub(crate)`. Consumers: `liberty-server`, `liberty-testkit`,
//! `xtask`. Changing a public item is an architecture change.
//!
//! ## Testing
//!
//! Narrowest loop: `cargo nextest run -p liberty-api -E 'test(<name>)'`.
//! End-to-end tests over real HTTP in `tests/it/` (one module per area:
//! `data`, `control`, `connection`, …) through `liberty-testkit`.
//!
//! ## Modules
//!
//! - `routes`: the endpoint rows, one module per family, the registry and the app.
//!   Management routes such as `access` and `aliases` use the management service's
//!   bearer proof and command pipeline via [`AppStateBuilder::management`].
//!   `routes/data/engine` is the query engine adapter.
//! - `framework`: the endpoint extension point (`EndpointSpec`, scope checks,
//!   the shared 501).
//! - `extract`: typed request extractors and the input rules they share.
//! - `host`: which host suffixes are served and what a `Host` addresses.
//! - `admission`: what a request must hold before bounded work (its
//!   budget, query slots, listener slots, result memory).
//! - `middleware`: cross-cutting request handling (compression, tracing,
//!   host, CORS, resource bounds).
//! - `error`: [`ApiError`] and its mapping onto the wire error table.
//! - `serve`: the transport adapter: the connection loop and its limits.
//! - `state`: [`AppState`], what every handler shares, and its builder,
//!   the one way to make one (it checks the cross-field rules).
//! - `telemetry`: the recording port ([`telemetry::Recorder`]), the
//!   trace-context port ([`telemetry::Propagation`]) and the tenant rule;
//!   instruments come from `liberty_core::telemetry`.
//! - `console`: isolated browser management router.

#![warn(missing_docs)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod admission;
mod console;
mod error;
mod extract;
mod framework;
mod host;
mod middleware;
mod routes;
mod serve;
mod state;
pub mod telemetry;

pub use admission::peer::{TrustedProxies, TrustedProxy, TrustedProxyError};
pub use admission::pool_partition::PoolPartition;
pub use admission::{AdmissionGates, GateKind, GateSnapshot};
pub use console::{
    ConsoleWriteSchemas, console_command_path, console_router, console_write_subschemas,
};
pub use error::{
    ApiError, AssetRefusal, BadRequestKind, InternalKind, NotFoundKind, WriteFailure,
    WriteFailureKind,
};
pub use extract::{ApiVersion, DatasetName, ProjectHost, RequestIdentity};
pub use framework::html::push_escaped_html;
pub use host::{
    HostConfig, HostConfigError, HostError, HostTarget, PROJECT_ID_HEADER, parse_host,
    request_host, resolve_target,
};
pub use middleware::cors::{CorsPolicy, CorsRevalidation};
pub use routes::{
    DEV_PROVIDER, PASSWORD_PROVIDER, ProjectQuery, ProjectReads, dev_login_path,
    oidc_callback_path, router,
};
pub use serve::{TlsError, Transport, serve, serve_router, tls_alpn_protocols};
pub use state::{
    AppState, AppStateBuilder, AppStateError, AssetServing, AssetUploads, PasswordLogin,
    PasswordLoginError,
};

// Layering edges declared before first use; delete a line once the crate uses that dependency.
use liberty_groq as _;
use liberty_image as _;
// Declared for the M1 handlers (tasks R3/R4).
use futures_util as _;
use percent_encoding as _;
use time as _;
use tokio as _;

#[cfg(feature = "testing")]
#[doc(hidden)]
pub use routes::frame_mutation;
