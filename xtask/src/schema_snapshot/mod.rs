//! `cargo xtask schema-snapshot` regenerates the store’s `schema/current.sql`.
//! `verify --bless` uses the same generator.
//!
//! - `command`: runs the store test that compares the snapshot with a freshly
//!   migrated database, in its rewrite mode.

mod command;

pub(crate) use command::Build;
pub use command::{Args, COMMAND, SNAPSHOT, regenerate, run};
