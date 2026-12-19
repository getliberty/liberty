//! What every scenario gets (`Ctx`) and a scenario's environment: its own
//! database, installed, seeded and settled.

use std::path::PathBuf;

use anyhow::Result;

use super::step::Restart;
use crate::cli::RunArgs;
use crate::report::progress;
use crate::server::Platform;
use crate::setup::{BenchDb, SchemaSpec, install, seed};

/// What every scenario gets.
#[derive(Debug, Clone)]
pub(crate) struct Ctx {
    pub(crate) database_url: String,
    pub(crate) args: RunArgs,
    pub(crate) raw_dir: Option<PathBuf>,
    /// How to restart the Postgres server (B5/B11 restart fault), if the
    /// bench may: the bench container, or `--restart-cmd`.
    pub(crate) restart: Option<Restart>,
    /// The dedicated bench server the run is on (`None`: the shared dev
    /// server): experiments that need a client on its socket (claim 8).
    pub(crate) platform: Option<Platform>,
}

/// A database installed and seeded for one scenario.
pub(crate) struct Env {
    pub(crate) db: BenchDb,
    pub(crate) datasets: Vec<i32>,
    pub(crate) spec: SchemaSpec,
}

impl Env {
    /// Creates, installs and seeds a database for `spec`.
    pub(crate) async fn prepare(ctx: &Ctx, spec: SchemaSpec) -> Result<Self> {
        let db = BenchDb::create(&ctx.database_url).await?;
        progress(&format!(
            "database {} ({:?}, {:?})",
            db.name(),
            spec.layout,
            spec.path
        ));
        let datasets = install(&db, spec).await?;
        let pool = db.pool(8, "bench-seed").await?;
        progress(&format!(
            "seeding {} documents × {} datasets",
            ctx.args.docs,
            datasets.len()
        ));
        seed(&pool, spec.layout, &datasets, ctx.args.docs).await?;
        pool.close().await;
        Ok(Self { db, datasets, spec })
    }

    /// Drops the database unless `--keep-db`.
    pub(crate) async fn finish(self, ctx: &Ctx) -> Result<()> {
        if ctx.args.keep_db {
            progress(&format!("kept database {}", self.db.name()));
            return Ok(());
        }
        self.db.drop_database().await
    }
}
