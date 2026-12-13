//! Dedicated same-origin console API. Never mounted on the Studio router.
//! - `browser`: request admission, origin policy and private responses.
//! - `auth`: user session lifecycle and per-request membership checks.
//! - `commands`: catalog-driven read dispatch and refusal statuses.
//! - `write`: catalog-driven writes: dry run, confirmation, conflicts.
//! - `envelope`: the JSON bodies and their schemas for the generator.
//!
//! Human review: auth, CSRF, the reverse-proxy boundary and writes.

mod auth;
mod browser;
mod commands;
mod envelope;
mod write;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, MatchedPath, Request};
use axum::middleware::from_fn_with_state;
use axum::routing::{get, post};
use http::uri::Authority;
use liberty_core::Limits;
use liberty_manage::{CatalogEntry, CommandName, ConsoleAuth, Service, catalog};
use tokio::sync::Semaphore;

use crate::admission::body_memory::BodyPool;

pub use envelope::{ConsoleWriteSchemas, console_write_subschemas};

const ROOT: &str = "/console/api/v1";

/// Absolute API path used by both the HTTP adapter and the console generator.
pub fn console_command_path(name: CommandName) -> String {
    format!("{ROOT}/commands/{name}")
}

// The same finite route set drives the router and the HTTP metric labels.
// Never retain path or query text supplied by a client.
static COMMANDS: LazyLock<HashMap<String, &'static CatalogEntry>> = LazyLock::new(|| {
    catalog()
        .iter()
        .filter(|entry| entry.is_console_read() || entry.is_console_write())
        .map(|entry| (console_command_path(entry.name()), entry))
        .collect()
});

static AUTH: LazyLock<[String; 3]> =
    LazyLock::new(|| ["session", "login", "logout"].map(|action| format!("{ROOT}/auth/{action}")));

pub(crate) fn matched_route(request: &Request) -> Option<&'static str> {
    let path = request.extensions().get::<MatchedPath>()?.as_str();
    COMMANDS
        .get_key_value(path)
        .map(|(key, _)| key)
        .or_else(|| AUTH.iter().find(|url| url.as_str() == path))
        .map(String::as_str)
}

struct Console {
    auth: ConsoleAuth,
    service: Service,
    host: Authority,
    origin: String,
    slots: Semaphore,
    bodies: BodyPool,
    timeout: Duration,
}

/// Build the isolated management API for a TLS reverse proxy preserving `host`.
/// Supply the client address through [`crate::serve_router`].
pub fn console_router(
    host: Authority,
    auth: ConsoleAuth,
    service: Service,
    limits: &Limits,
    telemetry: &crate::telemetry::Telemetry,
) -> Router {
    let state = Arc::new(Console {
        origin: format!("https://{host}"),
        host,
        auth,
        service,
        bodies: BodyPool::of(&limits.http),
        slots: Semaphore::new(limits.http.max_concurrent_requests),
        timeout: limits.http.request_timeout,
    });
    let [session, login, logout] = &*AUTH;
    let mut protected = Router::new().route(session, get(http::StatusCode::NO_CONTENT));
    for (path, &entry) in COMMANDS.iter() {
        let route = if entry.is_console_read() {
            commands::route(entry.name())
        } else {
            write::route(entry)
        };
        protected = protected.route(path, route);
    }
    let router = protected
        .route_layer(from_fn_with_state(state.clone(), auth::authorize))
        .route(login, post(auth::login))
        .route(logout, post(auth::logout))
        .layer(DefaultBodyLimit::max(limits.request.max_body_bytes))
        .layer(from_fn_with_state(state.clone(), browser::guard))
        .with_state(state);
    crate::middleware::trace::isolated(router, telemetry)
}
