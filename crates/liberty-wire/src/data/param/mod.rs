//! What the data endpoints' URL parameter structs share: the typed refusal
//! and the parsing of single values. Each family's struct parses the decoded
//! `(name, value)` pairs of a query string, in order.
//!
//! ## Modules
//!
//! - `error`: [`ParamError`], why a query string is refused.
//! - `scalar`: flags, `$name` JSON values, one-of choices, single use.

mod error;
pub(crate) mod scalar;

pub use error::ParamError;
