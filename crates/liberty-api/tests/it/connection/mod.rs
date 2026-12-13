//! Connection-level limits over raw TCP and HTTP/2 (security audit
//! 2026-12-03, SEC-2): a slow client loses its connection or its request,
//! never a slot.
//!
//! # Modules
//!
//! - `http1`, `http2`: heads, idle keep-alive, bodies, shutdown and the
//!   connection cap, over each protocol (`support`: what they share).
//! - `stall`: clients that stop taking a response (`response_write_stall`).
//! - `rate`: clients that take a response below `min_response_rate`.
//! - `retire`: connections retired by age or request count.
//! - `per_peer`: the connection cap of one client address.
//! - `refusals`: each connection a cap closes counts on
//!   `liberty.admission.refused`.
//! - `body_memory`: the request text budget shared by every request.
//! - `tls`: the server's own TLS: HTTP/2 by ALPN, and its handshake bounds.

mod body_memory;
mod http1;
mod http2;
mod per_peer;
mod rate;
mod refusals;
mod retire;
pub(crate) mod stall;
mod support;
mod tls;
