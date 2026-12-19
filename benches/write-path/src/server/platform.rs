//! The bench server a run uses, whichever platform it is on: one interface
//! (URL, lifecycle, restart fault, storage measurement, the claim 8 client)
//! over the container and the native cluster.

use anyhow::Result;
use tokio::process::Command;

use super::compose::Container;
use super::definition::BenchServer;
use super::native::Native;
use crate::cli::ServerChoice;

/// A dedicated bench server (never the shared dev server).
#[derive(Debug, Clone)]
pub(crate) enum Platform {
    Container(Container),
    Native(Native),
}

impl Platform {
    /// The bench server `choice` names; `None` for the shared dev server.
    pub(crate) fn of(choice: ServerChoice, def: &BenchServer) -> Result<Option<Self>> {
        let def = def.clone();
        Ok(match choice {
            ServerChoice::Bench => Some(Self::Container(Container { def })),
            ServerChoice::Native => Some(Self::Native(Native::new(def)?)),
            ServerChoice::Dev => None,
        })
    }

    /// Its URL.
    pub(crate) fn url(&self) -> String {
        match self {
            Self::Container(c) => c.url(),
            Self::Native(n) => n.url(),
        }
    }

    /// Creates it fresh and waits until it accepts connections.
    pub(crate) async fn up(&self) -> Result<()> {
        match self {
            Self::Container(c) => c.up().await,
            Self::Native(n) => n.up().await,
        }
    }

    /// Stops it and removes its data.
    pub(crate) async fn down(&self) -> Result<()> {
        match self {
            Self::Container(c) => c.down().await,
            Self::Native(n) => n.down().await,
        }
    }

    /// Restarts the server process (same data): the restart fault.
    pub(crate) async fn restart(&self) -> Result<()> {
        match self {
            Self::Container(c) => c.restart().await,
            Self::Native(n) => n.restart().await,
        }
    }

    /// What the restart fault runs, for the report.
    pub(crate) fn restart_label(&self) -> &'static str {
        match self {
            Self::Container(_) => "docker compose restart of the bench container",
            Self::Native(_) => "pg_ctl restart -m fast of the native cluster",
        }
    }

    /// `pg_test_fsync` on the server's data disk.
    pub(crate) async fn test_fsync(&self) -> Result<String> {
        match self {
            Self::Container(c) => c.test_fsync().await,
            Self::Native(n) => n.test_fsync().await,
        }
    }

    /// Whether the server's data disk is the host's (then its
    /// `pg_test_fsync` is the host's measurement too).
    pub(crate) fn on_host(&self) -> bool {
        matches!(self, Self::Native(_))
    }

    /// The claim 8 client: `psql` over the server's Unix socket, streaming
    /// `sql` on `db` into a pipe nobody reads.
    pub(crate) fn psql_into_stalled_pipe(&self, app: &str, db: &str, sql: &str) -> Command {
        match self {
            Self::Container(c) => c.psql_into_stalled_pipe(app, db, sql),
            Self::Native(n) => n.psql_into_stalled_pipe(app, db, sql),
        }
    }

    /// Platform, version and limits, for the conditions report.
    pub(crate) async fn describe(&self) -> Result<String> {
        match self {
            Self::Container(c) => c.describe().await,
            Self::Native(n) => n.describe().await,
        }
    }
}
