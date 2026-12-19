//! `bench.toml`, the one home of the bench servers' definition: the
//! container (`[postgres]`), the native cluster (`[native]`), when a run is
//! quiet (`[quiet]`) and what storage may certify (`[fsync]`).

use anyhow::{Context, Result};
use serde::Deserialize;

const DEFINITION: &str = include_str!("../../bench.toml");

/// `bench.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BenchServer {
    pub(crate) postgres: Postgres,
    pub(crate) native: NativeDef,
    pub(crate) quiet: Quiet,
    pub(crate) fsync: FsyncBounds,
}

/// `[postgres]`: the container, and the role and database both servers use.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Postgres {
    pub(crate) image: String,
    pub(crate) port: u16,
    pub(crate) user: String,
    pub(crate) password: String,
    pub(crate) database: String,
    pub(crate) cpus: String,
    pub(crate) memory: String,
}

/// `[native]`: the dedicated host cluster.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeDef {
    /// Directory of `initdb`, `pg_ctl`, `postgres`, `psql`, `pg_test_fsync`.
    pub(crate) pg_bin: String,
    pub(crate) port: u16,
    /// Data directory, relative to the workspace root.
    pub(crate) data_dir: String,
    /// Unix socket directory (absolute; macOS caps socket paths at 103 bytes).
    pub(crate) socket_dir: String,
}

/// `[quiet]`: when a run may certify.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(clippy::struct_field_names, reason = "the bench.toml keys")]
pub(crate) struct Quiet {
    pub(crate) max_load_before: f64,
    pub(crate) max_load_after: f64,
    pub(crate) max_foreign_cpu_percent: f64,
}

/// `[fsync]`: the storage a certifying run accepts.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FsyncBounds {
    pub(crate) max_server_flush_ms: f64,
    pub(crate) max_ratio_to_host: f64,
    pub(crate) min_flush_ms: f64,
    pub(crate) min_ratio_to_host: f64,
    pub(crate) max_drift_ratio: f64,
}

impl BenchServer {
    /// The definition compiled into this binary.
    pub(crate) fn load() -> Result<Self> {
        toml::from_str(DEFINITION).context("benches/write-path/bench.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::BenchServer;

    #[test]
    fn the_definition_pins_the_image_and_keeps_the_servers_apart() -> anyhow::Result<()> {
        let def = BenchServer::load()?;
        assert!(def.postgres.image.contains("@sha256:"), "pinned by digest");
        assert_ne!(def.postgres.port, def.native.port);
        assert!(def.fsync.min_flush_ms < def.fsync.max_server_flush_ms);
        assert!(def.fsync.min_ratio_to_host < 1.0 && def.fsync.max_ratio_to_host > 1.0);
        Ok(())
    }
}
