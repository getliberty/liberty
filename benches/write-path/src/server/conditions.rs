//! The conditions of a run (WPD §12: record each in the raw file):
//! quietness, hardware, the server's platform and limits, `SHOW ALL`, and
//! `pg_test_fsync` on the server's data disk and the host's. With
//! `--certify` every run starts here and is refused unless the machine is
//! quiet and the storage passes `[fsync]` (`fsync.rs`); at its end the
//! storage is measured again and a drift beyond `[fsync]` fails the run.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sqlx::{Connection, PgConnection};
use tokio::process::Command;

use super::definition::BenchServer;
use super::fsync::{FSYNC_SECS, Storage};
use super::platform::Platform;
use super::process::capture;
use super::quiet::{Phase, Quietness, require_quiet};
use crate::report::out;

/// The settings the report prints (the raw file has all of them).
const SHOWN: [&str; 8] = [
    "shared_buffers",
    "synchronous_commit",
    "wal_sync_method",
    "wal_compression",
    "checkpoint_timeout",
    "max_wal_size",
    "io_method",
    "track_wal_io_timing",
];

/// Prints (and with `raw_dir`, writes) the conditions; with `certify`,
/// fails unless the machine is quiet and the storage is fit. Returns the
/// storage measurement (`None` on the shared dev server: not measured).
pub(crate) async fn preflight(
    def: &BenchServer,
    platform: Option<&Platform>,
    url: &str,
    raw_dir: Option<&Path>,
    certify: bool,
) -> Result<Option<Storage>> {
    out("\n## Conditions\n");
    out(&format!(
        "quietness: {}",
        Quietness::measure().await?.line()
    ));
    let hardware = hardware().await?;
    out(&format!(
        "host: {}",
        hardware.split_whitespace().collect::<Vec<_>>().join(" ")
    ));
    let settings = show_all(url).await?;
    for key in SHOWN {
        if let Some((_, value)) = settings.iter().find(|(name, _)| name == key) {
            out(&format!("- {key} = {value}"));
        }
    }
    if let Some(dir) = raw_dir {
        std::fs::create_dir_all(dir)?;
        let mut text = String::new();
        for (k, v) in &settings {
            writeln!(text, "{k} = {v}")?;
        }
        std::fs::write(dir.join("show_all.txt"), text)?;
        std::fs::write(dir.join("hardware.txt"), &hardware)?;
    }
    let Some(platform) = platform else {
        out("storage: not measured (the shared dev server)");
        return Ok(None);
    };
    out(&platform.describe().await?);
    let method = settings
        .iter()
        .find(|(k, _)| k == "wal_sync_method")
        .map(|(_, v)| v.clone())
        .context("the server reports no wal_sync_method")?;
    let storage = measure_storage(def, platform, &method, raw_dir).await?;
    if certify {
        if let Err(why) = storage.verdict(&def.fsync) {
            bail!("refusing to certify on this storage: {why}");
        }
        if !settings
            .iter()
            .any(|(k, v)| k == "track_wal_io_timing" && v == "on")
        {
            bail!(
                "refusing to certify: track_wal_io_timing is off (f99 needs pg_stat_io WAL fsync time)"
            );
        }
        require_quiet(&def.quiet, Phase::Before).await?;
        out("certify: the machine meets bench.toml [quiet] and the storage meets [fsync]");
    }
    Ok(Some(storage))
}

/// The end-of-run storage check: measures again (raw files under
/// `<raw_dir>/end`) and fails on a drift beyond `[fsync] max_drift_ratio`.
pub(crate) async fn storage_after(
    def: &BenchServer,
    platform: &Platform,
    start: &Storage,
    raw_dir: Option<&Path>,
) -> Result<()> {
    out("\n## Storage at the end of the run\n");
    let end_dir: Option<PathBuf> = raw_dir.map(|d| d.join("end"));
    let end = measure_storage(def, platform, &start.server_method, end_dir.as_deref()).await?;
    match start.drift(&end, &def.fsync) {
        Ok(()) => {
            out(&format!(
                "storage stable: {:.3} → {:.3} ms/op",
                start.server_ms, end.server_ms
            ));
            Ok(())
        }
        Err(why) => bail!("the run is invalid: {why}"),
    }
}

/// `pg_test_fsync` on the server's data disk and (unless that is the
/// host's) on the host; printed, written to `raw_dir`, parsed.
async fn measure_storage(
    def: &BenchServer,
    platform: &Platform,
    method: &str,
    raw_dir: Option<&Path>,
) -> Result<Storage> {
    let server = platform.test_fsync().await?;
    out(&format!(
        "pg_test_fsync (server data disk):\n```\n{}\n```",
        server.trim()
    ));
    let host = if platform.on_host() {
        Some(server.clone())
    } else {
        host_pg_test_fsync(def).await?
    };
    match (&host, platform.on_host()) {
        (_, true) => out("pg_test_fsync (host disk): the server's data disk is the host's"),
        (Some(text), false) => out(&format!(
            "pg_test_fsync (host disk):\n```\n{}\n```",
            text.trim()
        )),
        (None, false) => out("pg_test_fsync (host disk): not installed on the host"),
    }
    if let Some(dir) = raw_dir {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join("pg_test_fsync.server.txt"), &server)?;
        if let Some(text) = &host {
            std::fs::write(dir.join("pg_test_fsync.host.txt"), text)?;
        }
    }
    let storage = Storage::parse(&server, method, host.as_deref(), platform.on_host())?;
    out(&storage.line());
    Ok(storage)
}

async fn hardware() -> Result<String> {
    if cfg!(target_os = "macos") {
        let mut cmd = Command::new("sysctl");
        cmd.args([
            "-n",
            "hw.model",
            "machdep.cpu.brand_string",
            "hw.ncpu",
            "hw.memsize",
            "kern.osproductversion",
        ]);
        capture(cmd, "sysctl hardware").await
    } else {
        tokio::fs::read_to_string("/proc/cpuinfo")
            .await
            .context("/proc/cpuinfo")
    }
}

/// Every setting (`SHOW ALL`), by name.
async fn show_all(url: &str) -> Result<Vec<(String, String)>> {
    let mut conn = PgConnection::connect(url)
        .await
        .with_context(|| format!("connecting to {url} (a bench server must be up: `write-path --server <native|bench> server up`)"))?;
    let settings: Vec<(String, String)> =
        sqlx::query_as("SELECT name, current_setting(name) FROM pg_settings ORDER BY name")
            .fetch_all(&mut conn)
            .await?;
    let version: String = sqlx::query_scalar("SELECT version()")
        .fetch_one(&mut conn)
        .await?;
    conn.close().await?;
    out(&format!(
        "server: {version}; {} settings (SHOW ALL)",
        settings.len()
    ));
    Ok(settings)
}

/// `pg_test_fsync` on the host disk: `[native] pg_bin`'s, else the one on
/// `PATH`; `None` when neither is installed.
async fn host_pg_test_fsync(def: &BenchServer) -> Result<Option<String>> {
    let pinned = Path::new(&def.native.pg_bin).join("pg_test_fsync");
    let tool = if pinned.exists() {
        pinned
    } else {
        PathBuf::from("pg_test_fsync")
    };
    let mut probe = Command::new(&tool);
    probe.arg("--version");
    match probe.output().await {
        Ok(output) if output.status.success() => {}
        Ok(output) => bail!("{} --version failed: {}", tool.display(), output.status),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(anyhow::Error::new(error).context("running pg_test_fsync --version"));
        }
    }
    let file = std::env::temp_dir().join("liberty-bench-pg_test_fsync.out");
    let mut cmd = Command::new(&tool);
    // pg_test_fsync removes its test file itself.
    cmd.args(["-s", FSYNC_SECS, "-f"]).arg(&file);
    Ok(Some(capture(cmd, "pg_test_fsync on the host").await?))
}
