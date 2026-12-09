//! Lookup bounds. `credential` shares data-plane reads, `bounded` caches only
//! refusals for management. Both use the TTL partitions in `digest` and
//! admission in `limiter`; wall time comes from the `liberty_core::Clock`
//! port. Human review: auth.

mod bounded;
mod credential;
mod digest;
mod limiter;

pub use bounded::{BoundedLookupError, BoundedLookups};
pub(crate) use credential::{Accepted, Credential, CredentialCache};
