//! Access API: the caller's own permissions, access requests and the
//! project's robots (API tokens). No route names another user.
//! - `resource`: the organization or project a route names.
//! - `check`: the caller's own permissions there (global host).
//! - `requests`: Studio's access requests (global and project host).
//! - `robots`: `sanity tokens` (list, create, delete, rotate) and the roles
//!   a robot may hold.
//! - `endpoints`: the family's [`ENDPOINTS`] table.
//!
//! Human review: management auth, exact tenant ids, self-inspection, token
//! secrecy and revocation.

mod check;
mod endpoints;
mod requests;
mod resource;
mod robots;

pub(super) use endpoints::ENDPOINTS;
