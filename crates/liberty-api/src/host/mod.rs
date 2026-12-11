//! Host-based routing: which suffixes are served, which host a request
//! addresses (`request`) and what that host addresses (`target`).

mod config;
mod request;
mod target;

pub use config::{HostConfig, HostConfigError};
pub use request::request_host;
pub(crate) use request::utf8_header;
pub use target::{HostError, HostTarget, PROJECT_ID_HEADER, parse_host, resolve_target};
