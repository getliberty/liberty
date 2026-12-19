//! What runs beside a step's load: the faults and events scheduled at half
//! time (a CHECKPOINT, a node kill, a server restart) and B10's open
//! REPEATABLE READ snapshot.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use sqlx::{Connection, Executor, PgConnection};
use tokio::task::JoinHandle;

use super::spec::Step;
use crate::path::Cluster;
use crate::report::progress;
use crate::server::Platform;
use crate::setup::BenchDb;

/// How the bench restarts the Postgres server.
#[derive(Debug, Clone)]
pub(crate) enum Restart {
    /// The dedicated bench server restarts itself.
    Server(Box<Platform>),
    /// `--restart-cmd`, run with `sh -c`.
    Shell(String),
}

impl Restart {
    /// What it runs, for the report.
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Server(platform) => platform.restart_label().to_owned(),
            Self::Shell(cmd) => format!("`{cmd}`"),
        }
    }

    async fn run(&self) -> Result<()> {
        match self {
            Self::Server(platform) => platform.restart().await,
            Self::Shell(cmd) => {
                let status = tokio::process::Command::new("sh")
                    .arg("-c")
                    .arg(cmd)
                    .status()
                    .await?;
                if !status.success() {
                    bail!("restart command `{cmd}` failed: {status}");
                }
                Ok(())
            }
        }
    }
}

/// The tasks scheduled at half time; each one's error is the step's.
#[derive(Default)]
pub(crate) struct AtHalf(Vec<JoinHandle<Result<()>>>);

impl AtHalf {
    /// Schedules `step`'s half-time events, `at` after the load starts.
    pub(crate) async fn schedule(
        step: &Step,
        db: &BenchDb,
        cluster: &Arc<Cluster>,
        first_ds: i32,
        restart: Option<&Restart>,
        at: Duration,
    ) -> Result<Self> {
        let mut tasks = Vec::new();
        if step.checkpoint_at_half {
            let mut conn = db.connect("bench-checkpoint").await?;
            tasks.push(tokio::spawn(async move {
                tokio::time::sleep(at).await;
                conn.execute("CHECKPOINT").await?;
                conn.close().await?;
                progress(&format!("CHECKPOINT issued at {:.0} s", at.as_secs_f64()));
                Ok(())
            }));
        }
        if step.kill_at_half {
            let cluster = Arc::clone(cluster);
            tasks.push(tokio::spawn(async move {
                tokio::time::sleep(at).await;
                let victim = cluster.victim(first_ds)?;
                cluster.kill(victim)?;
                progress(&format!(
                    "killed node {victim} at {:.0} s",
                    at.as_secs_f64()
                ));
                Ok(())
            }));
        }
        if step.restart_at_half {
            let restart = restart.cloned().ok_or_else(|| {
                anyhow!(
                    "{}: no way to restart this server (--restart-cmd)",
                    step.title
                )
            })?;
            tasks.push(tokio::spawn(async move {
                tokio::time::sleep(at).await;
                restart.run().await?;
                progress(&format!(
                    "restarted the server at {:.0} s",
                    at.as_secs_f64()
                ));
                Ok(())
            }));
        }
        Ok(Self(tasks))
    }

    /// Waits for every scheduled event.
    pub(crate) async fn join(self) -> Result<()> {
        for task in self.0 {
            task.await??;
        }
        Ok(())
    }
}

/// B10: a backup-like reader holding a REPEATABLE READ snapshot.
pub(crate) async fn open_snapshot(db: &BenchDb) -> Result<PgConnection> {
    let mut conn = db.connect("bench-snapshot").await?;
    // The backup-like reader is not an application role: no transaction_timeout.
    conn.execute("SET transaction_timeout = 0").await?;
    conn.execute("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    conn.execute("SELECT 1 FROM documents LIMIT 1").await?;
    Ok(conn)
}

/// Ends B10's snapshot.
pub(crate) async fn close_snapshot(mut conn: PgConnection) -> Result<()> {
    conn.execute("ROLLBACK").await?;
    conn.close().await?;
    Ok(())
}
