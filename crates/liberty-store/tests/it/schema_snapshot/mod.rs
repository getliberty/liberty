//! `schema/current.sql`: the schema every migration builds, as one generated
//! file (decision `2026-12-12-sql-structure-rules`, rule 9). Tests and docs
//! that check "SQL agrees with Rust" read it, never a migration number.
//!
//! Regenerate it after a migration with `cargo xtask schema-snapshot` (also
//! `cargo xtask verify --bless`); see `dump::REGENERATE`.

mod current;
mod dump;
