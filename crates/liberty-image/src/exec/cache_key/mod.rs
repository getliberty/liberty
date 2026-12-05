//! Cache keys for prepared requests.
//!
//! A key is the SHA-256 of a canonical, versioned byte encoding of the asset
//! (its SHA-1 bytes), what is served ([`Action`](crate::exec::Action): the plan, format and quality, the
//! decode shrink and the still-frame choice) and the options the output
//! depends on ([`ExecOptions`](crate::exec::ExecOptions): the
//! [`PlanLimits`] and `max_input_pixels`). Requests that
//! differ only in spelling (`w=100&h=100` vs `h=100&w=100`, or parameters
//! with no effect) resolve to the same plan and so share a key.
//!
//! The encoding is written field by field through [`CanonicalKey`], with an
//! explicit tag byte per enum variant and fixed-width little-endian numbers.
//! It does not depend on `Debug`, field names, derive order or the compiler
//! version. Each impl destructures its type exhaustively, so adding a field
//! to a plan type is a compile error here until the key covers it.

mod key;
mod plan;
#[cfg(test)]
mod sensitivity;
#[cfg(test)]
mod tests;

pub(in crate::exec) use key::cache_key;
