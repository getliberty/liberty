//! One home for the `<redacted>` `Debug` placeholder used by secret,
//! credential, token and digest types across every crate.
//!
//! - `marker`: [`REDACTED`], [`fmt_redacted`], [`redacted_option`] and
//!   [`redacted_patch`].

mod marker;

pub use marker::{REDACTED, fmt_redacted, redacted_option, redacted_patch};
