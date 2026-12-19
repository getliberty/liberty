//! The storage gate (WPD §12 conditions 2 and 3, `bench.toml` `[fsync]`).
//! The server's WAL flush (`pg_test_fsync`, one 8 kB write, with the
//! server's `wal_sync_method`, on the server's data disk) must be
//! - durable: not below a sanity floor no real durable device undercuts;
//!   for a container, also not far below the host's own durable flush (a
//!   flush that fast did not reach stable storage);
//! - not dominated by the platform: within an absolute bound and, for a
//!   container, within a ratio of the host's durable flush (a native
//!   server's disk is the host's: the ratio would compare a figure with
//!   itself, so it is not applied);
//! - stable: the end-of-run measurement within a ratio of the start's.
//!
//! The host's durable flush is `fsync_writethrough` (`F_FULLFSYNC`) on
//! macOS and `fdatasync` on Linux (`durable_method`).

use anyhow::{Result, anyhow};

use super::definition::FsyncBounds;

/// Seconds per `pg_test_fsync` test (`-s`): long enough that the start and
/// end-of-run measurements compare averages, not single-second noise.
pub(crate) const FSYNC_SECS: &str = "5";

/// The `pg_test_fsync` section every measurement is read from.
const SECTION: &str = "using one 8kB write";

/// The `wal_sync_method` that is a durable flush on this host's OS.
pub(crate) const fn durable_method() -> &'static str {
    if cfg!(target_os = "macos") {
        "fsync_writethrough"
    } else {
        "fdatasync"
    }
}

/// `durable_method` as the report names it.
const fn durable_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "fsync_writethrough (F_FULLFSYNC, macOS)"
    } else {
        "fdatasync (Linux)"
    }
}

/// Milliseconds per operation of `method` in `pg_test_fsync` output, from
/// the one-8kB-write section; `None` when the method is `n/a` there.
///
/// A line reads `        fdatasync     1430.474 ops/sec     699 usecs/op`.
pub(crate) fn ms_per_op(output: &str, method: &str) -> Result<Option<f64>> {
    let start = output
        .find(SECTION)
        .ok_or_else(|| anyhow!("pg_test_fsync output has no {SECTION:?} section"))?;
    for line in output[start..].lines().skip(1) {
        if line.trim().is_empty() {
            break;
        }
        let mut words = line.split_whitespace();
        if words.next() != Some(method) {
            continue;
        }
        let rest: Vec<&str> = words.collect();
        return match rest.as_slice() {
            ["n/a" | "n/a*", ..] => Ok(None),
            [_ops, "ops/sec", usecs, "usecs/op", ..] => {
                let usecs: f64 = usecs
                    .parse()
                    .map_err(|e| anyhow!("pg_test_fsync {method}: {usecs:?}: {e}"))?;
                Ok(Some(usecs / 1000.0))
            }
            _ => Err(anyhow!("pg_test_fsync {method}: unexpected line {line:?}")),
        };
    }
    Err(anyhow!(
        "pg_test_fsync output has no {method} line in {SECTION:?}"
    ))
}

/// What the storage gate compares.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Storage {
    /// The server's `wal_sync_method`.
    pub(crate) server_method: String,
    /// That method's flush on the server's data disk, ms per operation.
    pub(crate) server_ms: f64,
    /// The host's durable flush, ms per operation (`None`: not measured,
    /// which a certifying run on a container refuses).
    pub(crate) host_ms: Option<f64>,
    /// The server's data disk is the host's (native): no ratio checks.
    pub(crate) same_disk: bool,
}

impl Storage {
    /// Reads the server's and (when measured) the host's outputs.
    pub(crate) fn parse(
        server: &str,
        server_method: &str,
        host: Option<&str>,
        same_disk: bool,
    ) -> Result<Self> {
        let server_ms = ms_per_op(server, server_method)?.ok_or_else(|| {
            anyhow!("the server's pg_test_fsync has no {server_method} figure (n/a)")
        })?;
        let host_ms = match host {
            Some(text) => ms_per_op(text, durable_method())?,
            None => None,
        };
        Ok(Self {
            server_method: server_method.to_owned(),
            server_ms,
            host_ms,
            same_disk,
        })
    }

    /// `Ok(())` when the storage is fit to certify; else why not.
    pub(crate) fn verdict(&self, b: &FsyncBounds) -> Result<(), String> {
        let (s, method) = (self.server_ms, &self.server_method);
        if s < b.min_flush_ms {
            return Err(format!(
                "not durable: server {method} {s:.3} ms/op < the floor {} ms (bench.toml [fsync] min_flush_ms)",
                b.min_flush_ms
            ));
        }
        if s > b.max_server_flush_ms {
            return Err(format!(
                "server {method} {s:.3} ms/op > {} ms (bench.toml [fsync] max_server_flush_ms)",
                b.max_server_flush_ms
            ));
        }
        if self.same_disk {
            return Ok(());
        }
        let Some(host) = self.host_ms else {
            return Err(format!(
                "no host {} figure: install the PostgreSQL 18 tools (pg_test_fsync)",
                durable_label()
            ));
        };
        if s > b.max_ratio_to_host * host {
            return Err(format!(
                "server {method} {s:.3} ms/op > {}× the host's {} {host:.3} ms/op",
                b.max_ratio_to_host,
                durable_label()
            ));
        }
        if s < b.min_ratio_to_host * host {
            return Err(format!(
                "not durable: server {method} {s:.3} ms/op < {}× the host's {} {host:.3} ms/op",
                b.min_ratio_to_host,
                durable_label()
            ));
        }
        Ok(())
    }

    /// `Ok(())` when `end`'s server flush is within `max_drift_ratio` of
    /// `self`'s (either way); else why not.
    pub(crate) fn drift(&self, end: &Self, b: &FsyncBounds) -> Result<(), String> {
        let ratio = (end.server_ms / self.server_ms).max(self.server_ms / end.server_ms);
        if ratio > b.max_drift_ratio {
            return Err(format!(
                "the storage changed during the run: {} {:.3} → {:.3} ms/op ({ratio:.2}× > {}×, bench.toml [fsync] max_drift_ratio)",
                self.server_method, self.server_ms, end.server_ms, b.max_drift_ratio
            ));
        }
        Ok(())
    }

    /// One report line.
    pub(crate) fn line(&self) -> String {
        format!(
            "storage: server {} {:.3} ms/op; host {} {}",
            self.server_method,
            self.server_ms,
            durable_label(),
            self.host_ms
                .map_or_else(|| "not measured".to_owned(), |h| format!("{h:.3} ms/op"))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Storage, durable_method, ms_per_op};
    use crate::server::definition::{BenchServer, FsyncBounds};

    const LINUX: &str = "\
Compare file sync methods using one 8kB write:
(in \"wal_sync_method\" preference order, except fdatasync is Linux's default)
        open_datasync                      1453.071 ops/sec     688 usecs/op
        fdatasync                          1430.474 ops/sec     699 usecs/op
        fsync_writethrough                              n/a
        open_sync                          1411.519 ops/sec     708 usecs/op

Compare file sync methods using two 8kB writes:
        fdatasync                           900.000 ops/sec    1111 usecs/op
";

    const MAC: &str = "\
Compare file sync methods using one 8kB write:
        open_datasync                                   n/a
        fdatasync                         24000.000 ops/sec      41 usecs/op
        fsync_writethrough                  160.000 ops/sec    6250 usecs/op
";

    fn bounds() -> anyhow::Result<FsyncBounds> {
        Ok(BenchServer::load()?.fsync)
    }

    fn storage(server_ms: f64, host_ms: Option<f64>) -> Storage {
        Storage {
            server_method: "fdatasync".to_owned(),
            server_ms,
            host_ms,
            same_disk: false,
        }
    }

    fn native(server_ms: f64) -> Storage {
        Storage {
            server_method: "fsync_writethrough".to_owned(),
            server_ms,
            host_ms: Some(server_ms),
            same_disk: true,
        }
    }

    #[test]
    fn reads_the_one_write_section_only() -> anyhow::Result<()> {
        assert_eq!(ms_per_op(LINUX, "fdatasync")?, Some(0.699));
        assert_eq!(ms_per_op(LINUX, "fsync_writethrough")?, None);
        assert_eq!(ms_per_op(MAC, "fsync_writethrough")?, Some(6.25));
        assert!(ms_per_op(LINUX, "no_such_method").is_err());
        assert!(ms_per_op("garbage", "fdatasync").is_err());
        Ok(())
    }

    #[test]
    fn the_host_figure_is_the_os_durable_flush() -> anyhow::Result<()> {
        let host = if cfg!(target_os = "macos") {
            MAC
        } else {
            LINUX
        };
        let s = Storage::parse(LINUX, "fdatasync", Some(host), false)?;
        let expected = ms_per_op(host, durable_method())?;
        assert_eq!(s.host_ms, expected);
        assert!(expected.is_some(), "the OS's durable method has a figure");
        assert!(Storage::parse(LINUX, "fsync_writethrough", None, false).is_err());
        Ok(())
    }

    #[test]
    fn the_gate_needs_a_durable_unhindered_flush_and_a_host_figure() -> anyhow::Result<()> {
        let b = bounds()?;
        assert_eq!(storage(5.0, Some(6.25)).verdict(&b), Ok(()));
        assert!(storage(5.0, None).verdict(&b).is_err(), "no host figure");
        assert!(storage(64.0, Some(6.3)).verdict(&b).is_err(), "too slow");
        assert!(
            storage(9.0, Some(4.0)).verdict(&b).is_err(),
            "over the ratio"
        );
        let below_host = storage(0.7, Some(6.25)).verdict(&b);
        assert!(below_host.is_err_and(|why| why.starts_with("not durable")));
        let below_floor = storage(0.001, Some(0.001)).verdict(&b);
        assert!(below_floor.is_err_and(|why| why.starts_with("not durable")));
        Ok(())
    }

    #[test]
    fn a_native_server_is_judged_by_its_own_flush_only() -> anyhow::Result<()> {
        let b = bounds()?;
        // A power-loss-protected NVMe drive acknowledges a durable flush in
        // 20-40 µs: it must pass.
        assert_eq!(native(0.02).verdict(&b), Ok(()));
        assert_eq!(native(6.25).verdict(&b), Ok(()));
        assert!(native(64.0).verdict(&b).is_err(), "too slow");
        assert!(native(0.001).verdict(&b).is_err(), "below the sanity floor");
        Ok(())
    }

    #[test]
    fn the_end_of_run_storage_may_not_drift() -> anyhow::Result<()> {
        let b = bounds()?;
        let start = storage(5.0, Some(6.0));
        assert_eq!(start.drift(&storage(6.0, Some(6.0)), &b), Ok(()));
        assert!(start.drift(&storage(12.0, Some(6.0)), &b).is_err());
        assert!(start.drift(&storage(2.0, Some(6.0)), &b).is_err());
        Ok(())
    }
}
