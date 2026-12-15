//! `liberty token create|list|revoke` against a real database, run as the
//! built binary. Human review: auth.
//!
//! - `create`: stdout is exactly the token; only its digest is stored.
//! - `list`: every token of one project, never a secret or digest; text
//!   and `--format json`.
//! - `revoke`: the token stops authenticating once the cache entry
//!   expires; an unknown id and another project's id fail alike.
//! - `harness`: runs the binary, creates and lists tokens.

mod create;
pub(crate) mod harness;
mod list;
mod revoke;
