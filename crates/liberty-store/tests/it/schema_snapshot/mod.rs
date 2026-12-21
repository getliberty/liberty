//! `schema/current.sql`: the schema every migration builds, as one generated
//! file. Tests and docs that check "SQL agrees with Rust" read it, never a
//! migration number.
//!
//! Regenerate it after a migration with `cargo xtask schema-snapshot` (also
//! `cargo xtask verify --bless`); see `dump::REGENERATE`.

mod current;
mod dump;
