//! The bench container: `docker compose` for `compose.yaml` (project
//! `liberty-bench`, its own port and volume), with `bench.toml`'s values.

use std::path::Path;

use anyhow::Result;
use tokio::process::Command;

use super::definition::BenchServer;
use super::fsync::FSYNC_SECS;
use super::process::{capture, run};

/// The compose project name; containers outside it are "foreign".
pub(crate) const PROJECT: &str = "liberty-bench";

/// Where `pg_test_fsync` writes its test file inside the container (on the
/// data volume, so it measures the storage WAL is on).
const TEST_FILE: &str = "/var/lib/postgresql/pg_test_fsync.out";

/// The dedicated bench container.
#[derive(Debug, Clone)]
pub(crate) struct Container {
    pub(crate) def: BenchServer,
}

impl Container {
    /// `postgres://…` of the bench database (TCP on 127.0.0.1).
    pub(crate) fn url(&self) -> String {
        let pg = &self.def.postgres;
        format!(
            "postgres://{}:{}@127.0.0.1:{}/{}",
            pg.user, pg.password, pg.port, pg.database
        )
    }

    /// `docker compose -f compose.yaml <args>` with the definition's values.
    fn compose(&self, args: &[&str]) -> Command {
        let pg = &self.def.postgres;
        let mut cmd = Command::new("docker");
        cmd.arg("compose")
            .arg("-f")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("compose.yaml"))
            .args(args)
            .env("LIBERTY_BENCH_PG_IMAGE", &pg.image)
            .env("LIBERTY_BENCH_PG_PORT", pg.port.to_string())
            .env("LIBERTY_BENCH_PG_USER", &pg.user)
            .env("LIBERTY_BENCH_PG_PASSWORD", &pg.password)
            .env("LIBERTY_BENCH_PG_DATABASE", &pg.database)
            .env("LIBERTY_BENCH_PG_CPUS", &pg.cpus)
            .env("LIBERTY_BENCH_PG_MEMORY", &pg.memory);
        cmd
    }

    /// Starts the container on a fresh volume and waits until healthy.
    pub(crate) async fn up(&self) -> Result<()> {
        run(
            self.compose(&["down", "--volumes"]),
            "compose down (fresh volume)",
        )
        .await?;
        run(self.compose(&["up", "--detach", "--wait"]), "compose up").await
    }

    /// Restarts the server process (same volume) and waits until healthy.
    pub(crate) async fn restart(&self) -> Result<()> {
        run(self.compose(&["restart", "postgres"]), "compose restart").await?;
        run(
            self.compose(&["up", "--detach", "--wait"]),
            "compose up (wait healthy)",
        )
        .await
    }

    /// Removes the container and its volume (this project's only).
    pub(crate) async fn down(&self) -> Result<()> {
        run(self.compose(&["down", "--volumes"]), "compose down").await
    }

    /// `pg_test_fsync` on the data volume, inside the container.
    pub(crate) async fn test_fsync(&self) -> Result<String> {
        capture(
            self.compose(&[
                "exec",
                "-T",
                "postgres",
                "pg_test_fsync",
                "-s",
                FSYNC_SECS,
                "-f",
                TEST_FILE,
            ]),
            "pg_test_fsync in the bench container",
        )
        .await
    }

    /// `psql -c sql` on `db` inside the container, its output piped into
    /// a process that never reads it (claim 8).
    pub(crate) fn psql_into_stalled_pipe(&self, app: &str, db: &str, sql: &str) -> Command {
        self.compose(&[
            "exec",
            "-T",
            "-e",
            &format!("PGAPPNAME={app}"),
            "postgres",
            "sh",
            "-c",
            "psql -X -q -U \"$POSTGRES_USER\" -d \"$1\" -c \"$2\" | sleep 20",
            "sh",
            db,
            sql,
        ])
    }

    /// The container's limits, for the conditions report.
    pub(crate) async fn describe(&self) -> Result<String> {
        let mut docker = Command::new("docker");
        docker.args([
            "info",
            "--format",
            "{{.ServerVersion}} {{.OperatingSystem}} cpus={{.NCPU}} mem={{.MemTotal}}",
        ]);
        let pg = &self.def.postgres;
        Ok(format!(
            "bench container (docker {}): cpus {} memory {} image {}",
            capture(docker, "docker info").await?.trim(),
            pg.cpus,
            pg.memory,
            pg.image
        ))
    }
}
