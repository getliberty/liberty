//! Tools installed per user, not by setup: one resolver finds them
//! (`resolve`: `PATH`, then cargo's bin directory) with an install hint when
//! one is missing, and `compile_cache` reports whether builds go through
//! sccache.
//!
//! - `compile_cache`: whether builds go through a compile cache (sccache as cargo's
//!   `rustc-wrapper`), and how to turn it on.
//! - `resolve`: finding the external tools the ladder runs that are installed per user, not by
//!   setup (`typos`, `cargo-shear`, `sccache`).

mod compile_cache;
mod resolve;

#[cfg(test)]
mod tests;

pub(crate) use compile_cache::status_line;
pub(crate) use resolve::{SCCACHE, SHEAR, TYPOS, find};
