//! Integration tests for `liberty sanity` and `liberty env` (MY1).
//!
//! # Modules
//!
//! - `harness`: shared binary runner and shell-evaluation helpers.
//! - `env`: four-variable SSOT, shell escaping, ambient token scrubbing, help output.
//! - `security`: HTTPS enforcement, `0700` home isolation & symlink defense, `0600` token-file checks.
//! - `spawn`: binary discovery (`node_modules/.bin/sanity`, then `PATH`) and exit-code passthrough.

mod env;
mod harness;
mod security;
mod spawn;
