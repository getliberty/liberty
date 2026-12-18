//! The data-driven upstream layer: the lock `conformance/upstream.toml`
//! (pins, fetch kinds, GROQ versions), the generic fetchers, and
//! `cargo xtask upstream`. Which suites exist is [`crate::suites::ALL`].
//!
//! - `command`: inspects and bumps pinned upstream suites.
//! - `fetch`: the generic fetchers: one per `super::Fetch` kind, written once for every suite.
//! - `ids`: the typed strings of the upstream layer, each validated once where it is parsed.
//! - `lock`: the pinned revision of every upstream suite, how to fetch it, and the GROQ version a
//!   GROQ suite is judged against.

mod command;
mod fetch;
mod ids;
mod lock;

pub use command::{Args, run};
pub use fetch::{FetchReport, download, fetch, latest, sha256_hex, verify_sha256, write_file};
pub use ids::{CommitId, FileName, Sha256};
pub use lock::{Fetch, Pin, Revision, SuiteLock, checkout_dir};
