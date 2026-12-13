//! Project CORS origins on the global host, as `sanity cors add|list|delete`
//! calls them (API `v2025-08-14`). The catalog
//! commands decide everything: the grant, the origin's normal form, the
//! duplicate check and the tenant.
//! - `origins`: the handlers and the `{id}` segment.
//! - `endpoints`: the family's [`ENDPOINTS`] table.
//!
//! Human review: management auth, tenant ids; CORS is a security boundary.

mod endpoints;
mod origins;

pub(super) use endpoints::ENDPOINTS;
