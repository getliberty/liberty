//! The connection loop: the router behind connection-level limits (security audit 2026-12-03,
//! SEC-2), over plain HTTP or TLS ([`Transport`]); the one way the API is served ([`serve`]).
//!
//! `axum::serve` sets no timer, so hyper skips its header-read timeout, and it caps nothing.
//! Here, from [`HttpLimits`](liberty_core::HttpLimits), for every transport alike:
//!
//! - at most `max_connections` connections are open; at the cap the loop stops accepting (the
//!   kernel backlog holds new ones) until one closes;
//! - a new connection has `header_read_timeout` to finish its TLS handshake ([`connector`]) and
//!   again to show its protocol (an HTTP/1 request line or the HTTP/2 preface: [`preface`]); an
//!   HTTP/1 client has the same time for each request head, which also closes an idle keep-alive
//!   connection;
//! - a connection with no request in progress for `connection_idle_timeout` is shut down
//!   gracefully ([`activity`], [`connection`]), HTTP/2 included; HTTP/2 also PINGs an idle peer
//!   every `http2_keep_alive_interval` and closes it when no answer comes within
//!   `http2_keep_alive_timeout`;
//! - a connection whose client stops taking a response (never reads, or never opens its HTTP/2
//!   window) for `response_write_stall` is dropped ([`stall`]); a response taken below
//!   `min_response_rate` is ended alone (its HTTP/2 stream reset: [`body`]); a query result not
//!   sent whole by its completion deadline (`min_result_rate`) drops the connection too
//!   ([`CompletionDeadline`]);
//! - a connection is retired at `max_connection_age` or `max_requests_per_connection` without
//!   cutting a healthy response (HTTP/1 closes after it; HTTP/2 closes `shutdown_grace` after its
//!   last response body ended: [`connection`]);
//! - HTTP/2 (h2c, or h2 over TLS by ALPN) is bounded by `http2_max_concurrent_streams` and
//!   `http2_max_header_list_bytes`;
//! - request bodies have a size-aware deadline inside the router (`bounds`).
//!
//! Shutdown is graceful within a deadline: the loop stops accepting, every connection shuts down
//! gracefully (open requests finish), and after `shutdown_grace` the connections still open
//! (listener streams, which never finish on their own) are closed; then [`serve`] returns.
//!
//! # Modules
//!
//! - `run`: [`serve`], the accept loop, the connection builder and shutdown.
//! - `transport`: [`Transport`], plain HTTP or TLS (ALPN h2, then http/1.1).
//! - `connector`, `handshake`: one accepted connection (TLS handshake, then HTTP); failed handshakes.
//! - `preface`: the deadline on a new connection until it shows its protocol.
//! - `connection`: one connection's life: idle shutdown, retirement, stalls.
//! - `activity`: the requests of one connection, in progress and served.
//! - `body`: the response body sent, in bounded chunks, tracked for stalls.
//! - `stall`: the stall registry and the `WriteWatch` I/O adapter.
//! - `endless`: the marker on response bodies that never end on their own.

mod activity;
mod body;
mod connection;
mod connector;
mod endless;
mod handshake;
mod preface;
mod run;
mod stall;
pub(crate) mod transport;

pub(crate) use body::MAX_CHUNK;
pub(crate) use endless::EndlessStream;
pub use run::{serve, serve_router};
pub(crate) use stall::{CompletionDeadline, Unsent};
pub use transport::{TlsError, Transport, tls_alpn_protocols};
