//! Rules over the workspace's configuration files.
//! - `clippy_configs`: member `.clippy.toml` files, the root config plus the
//!   I/O-free template (`io_free.clippy.toml`) where marked;
//! - `mutants_baseline`: the surviving-mutant baseline only shrinks versus the base revision;
//! - `root_layout`: the root allow-list;
//! - `schema_snapshot`: the store's generated `schema/current.sql` exists and is marked.

mod clippy_configs;
mod mutants_baseline;
mod root_layout;
mod schema_snapshot;

pub(crate) use clippy_configs::ClippyConfigs;
pub(super) use clippy_configs::is_marked_io_free;
pub(crate) use mutants_baseline::MutantsBaseline;
pub(crate) use root_layout::RootLayout;
pub(crate) use schema_snapshot::SchemaSnapshot;
