//! The TLS-terminating proxy: terminates TLS for the intercepted hosts with the test
//! CA's leaf and forwards every request, unchanged, to Liberty over HTTP.
//!
//! - `access_log`: the proxy's record of what it saw: every request with its outcome, every refused
//!   host, so new upstream hosts and paths surface as explicit failures.
//! - `forward`: request forwarding: one decrypted request in, the same request (minus hop-by-hop
//!   headers) to the upstream, its response streamed back.
//! - `headers`: hop-by-hop header handling (RFC 9110 §7.6.1): headers that describe one
//!   connection, not the message, and so must not cross the proxy.
//! - `server`: the proxy's listener: accepts TCP, terminates TLS, serves HTTP/2 or HTTP/1.1 (with
//!   upgrades) on each connection through the proxy.
//! - `tls`: TLS termination: serves the CA-issued leaf to intercepted hosts and refuses (and
//!   records) every other server name.
//! - `upgrade`: protocol upgrades (WebSocket): once both sides switched protocols, the proxy pipes
//!   raw bytes between them.
//! - `upstream`: the server the proxy forwards to (Liberty).

mod access_log;
mod forward;
mod headers;
mod server;
mod tls;
mod upgrade;
mod upstream;

pub use access_log::RefusedHosts;
pub(in crate::intercept) use forward::text_answer;
pub(crate) use server::start_session_proxy;
pub use server::{ProxyConfig, ProxyHandle, start_proxy};
