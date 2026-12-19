//! The native bench cluster (G1b's certifying server, WPD §12 conditions 2
//! and 3): PostgreSQL 18 on the host, `initdb` into `[native] data_dir`
//! with the pinned `postgres.conf` plus this cluster's own port, Unix
//! socket and the host's durable `wal_sync_method`; started and stopped by
//! the harness with `pg_ctl`. It touches no other cluster: the data
//! directory is validated to lie under the workspace's `target/`
//! (`data_dir.rs`) and removed only when it carries the bench's marker.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use tokio::process::Command;

use super::data_dir::DataDir;
use super::definition::BenchServer;
use super::fsync::{FSYNC_SECS, durable_method};
use super::process::{capture, run};

/// `pg_ctl status`'s exit code for "no server running".
const NOT_RUNNING: i32 = 3;

/// The dedicated native cluster.
#[derive(Debug, Clone)]
pub(crate) struct Native {
    pub(crate) def: BenchServer,
    data: DataDir,
}

impl Native {
    /// The cluster `def` defines; fails when `[native] data_dir` is not a
    /// plain path under the workspace's `target/`.
    pub(crate) fn new(def: BenchServer) -> Result<Self> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let data = DataDir::resolve(&root, &def.native.data_dir)?;
        Ok(Self { def, data })
    }

    fn bin(&self, tool: &str) -> PathBuf {
        Path::new(&self.def.native.pg_bin).join(tool)
    }

    fn data_dir(&self) -> &Path {
        self.data.path()
    }

    fn port(&self) -> String {
        self.def.native.port.to_string()
    }

    /// `postgres://…` over the cluster's Unix socket.
    pub(crate) fn url(&self) -> String {
        let pg = &self.def.postgres;
        format!(
            "postgres://{}:{}@localhost:{}/{}?host={}",
            pg.user, pg.password, self.def.native.port, pg.database, self.def.native.socket_dir
        )
    }

    /// `postgres --version`, failing with what to install when the
    /// binaries are missing or not PostgreSQL 18.
    pub(crate) async fn version(&self) -> Result<String> {
        let postgres = self.bin("postgres");
        if !postgres.exists() {
            bail!(
                "PostgreSQL 18 not found: {} does not exist. Install postgresql@18 (`brew install postgresql@18`) or set [native] pg_bin in benches/write-path/bench.toml",
                postgres.display()
            );
        }
        let mut cmd = Command::new(&postgres);
        cmd.arg("--version");
        let version = capture(cmd, "postgres --version").await?.trim().to_owned();
        if !version.contains("PostgreSQL) 18") {
            bail!(
                "{} is {version:?}, not PostgreSQL 18: install postgresql@18 or fix [native] pg_bin",
                postgres.display()
            );
        }
        Ok(version)
    }

    /// A fresh cluster: stops and removes the previous bench cluster,
    /// `initdb`, writes the configuration, starts it and creates the bench
    /// database.
    pub(crate) async fn up(&self) -> Result<()> {
        self.version().await?;
        self.down().await?;
        let data = self.data_dir().to_path_buf();
        let parent = data
            .parent()
            .with_context(|| format!("{} has no parent directory", data.display()))?;
        std::fs::create_dir_all(parent)?;
        let pwfile = parent.join("write-path-pg.pwfile");
        std::fs::write(&pwfile, &self.def.postgres.password)?;
        let mut initdb = Command::new(self.bin("initdb"));
        initdb
            .arg("-D")
            .arg(&data)
            .args(["-U", &self.def.postgres.user])
            .args(["--auth-local=trust", "--auth-host=scram-sha-256"])
            .arg(format!("--pwfile={}", pwfile.display()))
            .args(["-E", "UTF8", "--locale=C", "--no-instructions"]);
        let initialised = run(initdb, "initdb").await;
        std::fs::remove_file(&pwfile)?;
        initialised?;
        self.data.mark()?;
        std::fs::write(data.join("postgresql.conf"), self.config())?;
        std::fs::create_dir_all(&self.def.native.socket_dir)?;
        self.pg_ctl("start").await?;
        let mut createdb = Command::new(self.bin("createdb"));
        createdb
            .args(["-h", &self.def.native.socket_dir, "-p", &self.port()])
            .args(["-U", &self.def.postgres.user, &self.def.postgres.database]);
        run(createdb, "createdb").await
    }

    /// The cluster's `postgresql.conf`: the pinned settings, then its own.
    fn config(&self) -> String {
        let pinned = Path::new(env!("CARGO_MANIFEST_DIR")).join("postgres.conf");
        format!(
            "# Written by `write-path --server native server up`.\n\
             include '{}'\n\
             port = {}\n\
             listen_addresses = '127.0.0.1'\n\
             unix_socket_directories = '{}'\n\
             wal_sync_method = {}   # the host's durable flush (WPD §12 condition 3)\n",
            pinned.display(),
            self.def.native.port,
            self.def.native.socket_dir,
            durable_method()
        )
    }

    async fn pg_ctl(&self, action: &str) -> Result<()> {
        let data = self.data_dir();
        let mut cmd = Command::new(self.bin("pg_ctl"));
        cmd.arg("-D")
            .arg(data)
            .arg("-l")
            .arg(data.join("server.log"))
            .args(["-w", "-t", "120", "-m", "fast", action]);
        run(cmd, &format!("pg_ctl {action}")).await
    }

    /// Restarts the server (same data): the B5/B11 restart fault.
    pub(crate) async fn restart(&self) -> Result<()> {
        self.pg_ctl("restart").await
    }

    /// Stops the bench cluster and removes its data directory; refuses a
    /// directory without the bench's marker (before stopping anything).
    pub(crate) async fn down(&self) -> Result<()> {
        if self.data_dir().join("postmaster.pid").exists() {
            self.data.require_marked()?;
            if self.running().await? {
                self.pg_ctl("stop").await?;
            }
        }
        Ok(self.data.remove()?)
    }

    /// `pg_ctl status`, its output captured: 0 running, 3 not running,
    /// anything else an error carrying its stderr.
    async fn running(&self) -> Result<bool> {
        let mut cmd = Command::new(self.bin("pg_ctl"));
        cmd.arg("-D").arg(self.data_dir()).arg("status");
        let out = cmd.output().await.context("pg_ctl status: cannot start")?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(NOT_RUNNING) => Ok(false),
            _ => bail!(
                "pg_ctl status failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        }
    }

    /// `pg_test_fsync` on the data directory's disk.
    pub(crate) async fn test_fsync(&self) -> Result<String> {
        let mut cmd = Command::new(self.bin("pg_test_fsync"));
        // pg_test_fsync removes its test file itself.
        cmd.args(["-s", FSYNC_SECS, "-f"])
            .arg(self.data_dir().join("pg_test_fsync.out"));
        capture(cmd, "pg_test_fsync on the native cluster's disk").await
    }

    /// `psql -c sql` on `db` over the socket, its output piped into a
    /// process that never reads it (claim 8).
    pub(crate) fn psql_into_stalled_pipe(&self, app: &str, db: &str, sql: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg("\"$1\" -X -q -h \"$2\" -p \"$3\" -U \"$4\" -d \"$5\" -c \"$6\" | sleep 20")
            .arg("sh")
            .arg(self.bin("psql"))
            .args([
                &self.def.native.socket_dir,
                &self.port(),
                &self.def.postgres.user,
                db,
                sql,
            ])
            .env("PGAPPNAME", app);
        cmd
    }

    /// For the conditions report.
    pub(crate) async fn describe(&self) -> Result<String> {
        Ok(format!(
            "native cluster: {} at {}, socket {}, no CPU or memory limit",
            self.version().await?,
            self.data_dir().display(),
            self.def.native.socket_dir
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::Native;
    use crate::server::definition::BenchServer;

    #[test]
    fn the_cluster_uses_its_own_port_socket_and_the_pinned_settings() -> anyhow::Result<()> {
        let native = Native::new(BenchServer::load()?)?;
        let url = native.url();
        assert!(
            url.contains(&format!(":{}/", native.def.native.port)),
            "{url}"
        );
        assert!(
            url.ends_with(&format!("?host={}", native.def.native.socket_dir)),
            "{url}"
        );
        assert_ne!(native.def.native.port, native.def.postgres.port);
        let config = native.config();
        assert!(config.contains("postgres.conf'"), "{config}");
        assert!(config.contains("wal_sync_method"), "{config}");
        Ok(())
    }
}
