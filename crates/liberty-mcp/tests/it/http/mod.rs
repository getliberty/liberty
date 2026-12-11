//! The streamable HTTP service.
//!
//! - `authorization.rs`: the `Authorization` header's one strict parser.
//! - `support.rs`: the service under test and requests to it.
//! - `guards.rs`: bearer token, `Host`, `Origin` and the body cap.
//! - `confirm.rs`: destructive calls over HTTP, per protocol version.
//! - `unavailable.rs`: a token that cannot be checked is 503 or 500, never 401.

mod authorization;
mod confirm;
mod guards;
mod support;
mod unavailable;
