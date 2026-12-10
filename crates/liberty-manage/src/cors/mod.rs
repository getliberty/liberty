//! CORS origins: the one origin model of Liberty, and the `cors.*` command
//! inputs.
//!
//! - `origin`: [`CorsOrigin`], an origin parsed and normalised as the Sanity
//!   CLI does (MGMT-R §3.1), and [`OriginError`].
//! - `pattern`: wildcard origins and their matching (MGMT-R §3.2).
//! - `origin_set`: [`CorsRule`] (an origin and its credentials flag) and
//!   [`OriginSet`], a project's rules compiled for the per-request
//!   [`CorsDecision`].
//!
//! The model is pure: no I/O (the commands' store calls live in
//! `command/cors`). The API's CORS middleware asks an [`OriginSet`] per
//! project, compiled from the stored origins (task MX3). **Security (human review):** these rules decide which
//! websites a browser lets read answers and send credentials.

mod origin;
mod origin_set;
mod pattern;

pub use crate::command::cors::{Add, Delete, List, Origin};
pub use origin::{CorsOrigin, OriginError};
pub use origin_set::{CorsDecision, CorsRule, OriginSet};
