//! The bench's own database: created for one run on the server
//! `DATABASE_URL` names (the dev Postgres, `deploy/dev/devenv.toml`), dropped
//! at the end. The database in the URL is used only to issue `CREATE` and
//! `DROP DATABASE`; no bench data ever lands in it.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, Connection, Executor, PgConnection, PgPool};

/// Every bench database starts with this; `DROP DATABASE` refuses anything
/// else, so a bug can never drop a developer's or a test's database.
const PREFIX: &str = "liberty_bench_wp_";

/// The backend pids of every connection a run opened, for the per-backend
/// statistics of PostgreSQL 18 (`pg_stat_get_backend_io`/`_wal`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Backends(Arc<Mutex<Vec<i32>>>);

impl Backends {
    fn push(&self, pid: i32) -> Result<()> {
        self.0
            .lock()
            .map_err(|poisoned| anyhow::anyhow!("backend registry poisoned: {poisoned}"))?
            .push(pid);
        Ok(())
    }

    /// The pids registered so far.
    pub(crate) fn pids(&self) -> Result<Vec<i32>> {
        Ok(self
            .0
            .lock()
            .map_err(|poisoned| anyhow::anyhow!("backend registry poisoned: {poisoned}"))?
            .clone())
    }
}

/// A database created for this run.
#[derive(Debug, Clone)]
pub(crate) struct BenchDb {
    admin: PgConnectOptions,
    name: String,
    options: PgConnectOptions,
    backends: Backends,
}

impl BenchDb {
    /// Creates `liberty_bench_wp_<pid>_<millis>` on the server `url` names.
    pub(crate) async fn create(url: &str) -> Result<Self> {
        let admin: PgConnectOptions = url
            .parse()
            .with_context(|| "DATABASE_URL is not a postgres:// URL (see `cargo xtask env`)")?;
        let millis = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let name = format!("{PREFIX}{}_{millis}", std::process::id());
        let mut conn = PgConnection::connect_with(&admin).await.with_context(|| {
            format!(
                "cannot reach the server of DATABASE_URL ({}:{}); is the dev Postgres up (`cargo xtask setup`)?",
                admin.get_host(),
                admin.get_port()
            )
        })?;
        // `name` is digits and the constant prefix: nothing to quote.
        conn.execute(AssertSqlSafe(format!(
            "CREATE DATABASE {name} TEMPLATE template0 ENCODING 'UTF8'"
        )))
        .await
        .with_context(|| format!("CREATE DATABASE {name}"))?;
        conn.close().await?;
        let options = admin.clone().database(&name);
        Ok(Self {
            admin,
            name,
            options,
            backends: Backends::default(),
        })
    }

    /// The database name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Connection options for this database.
    pub(crate) fn options(&self) -> PgConnectOptions {
        self.options.clone()
    }

    /// Every backend this run's pools opened.
    pub(crate) fn backends(&self) -> &Backends {
        &self.backends
    }

    /// A pool of at most `max` connections named `app` (visible as
    /// `application_name` to the wait-event sampler); each new connection's
    /// pid is registered for the per-backend counters.
    pub(crate) async fn pool(&self, max: u32, app: &str) -> Result<PgPool> {
        let backends = self.backends.clone();
        PgPoolOptions::new()
            .max_connections(max)
            .min_connections(max)
            .after_connect(move |conn, _meta| {
                let backends = backends.clone();
                Box::pin(async move {
                    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                        .fetch_one(&mut *conn)
                        .await?;
                    backends
                        .push(pid)
                        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
                    Ok(())
                })
            })
            .connect_with(self.options.clone().application_name(app))
            .await
            .with_context(|| {
                format!(
                    "connecting pool `{app}` ({max} connections) to {}",
                    self.name
                )
            })
    }

    /// One connection outside every pool (claims, faults, snapshots).
    pub(crate) async fn connect(&self, app: &str) -> Result<PgConnection> {
        let mut conn = PgConnection::connect_with(&self.options.clone().application_name(app))
            .await
            .with_context(|| format!("connecting `{app}` to {}", self.name))?;
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut conn)
            .await?;
        self.backends.push(pid)?;
        Ok(conn)
    }

    /// Drops the database (terminating its remaining sessions).
    pub(crate) async fn drop_database(self) -> Result<()> {
        if !self.name.starts_with(PREFIX) {
            bail!("refusing to drop {}: not a bench database", self.name);
        }
        let mut conn = PgConnection::connect_with(&self.admin).await?;
        conn.execute(AssertSqlSafe(format!(
            "DROP DATABASE {} WITH (FORCE)",
            self.name
        )))
        .await
        .with_context(|| format!("DROP DATABASE {}", self.name))?;
        conn.close().await?;
        Ok(())
    }
}
