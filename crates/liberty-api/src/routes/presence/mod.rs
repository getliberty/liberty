//! `GET /{version}/socket/{dataset}`: Sanity Studio Live Presence WebSocket
//! endpoint speaking the Bifur JSON-RPC 2.0 protocol.
//!
//! - `handler`: HTTP upgrade route (`ENDPOINTS`) and admission slot wiring.
//! - `auth`: shared Bearer authentication, membership, read-access and
//!   [`Reauthorize`](crate::routes::data::listen::Reauthorize) wiring.
//! - `session`: WebSocket transport loop, heartbeats, revocation, shutdown.
//! - `dispatch`: Bifur JSON-RPC 2.0 method dispatch and rate limiting.

mod auth;
mod dispatch;
mod handler;
mod reply;
mod session;

pub(crate) use handler::ENDPOINTS;
