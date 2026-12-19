//! The benchmark's own database: named `liberty_bench*` next to the one
//! `DATABASE_URL` names, created empty for every run and dropped after.

use anyhow::{Context, Result, bail};
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use url::Url;

/// Every benchmark database starts with this, so a mistyped name can never
/// drop the dev or e2e database.
const NAME_PREFIX: &str = "liberty_bench";

/// A benchmark database: where it lives and how to drop it.
#[derive(Debug, Clone)]
pub(crate) struct Database {
    admin_url: String,
    name: String,
}

impl Database {
    /// The database `name` next to the one `admin_url` names; refuses
    /// anything but `liberty_bench*`, and the admin database itself.
    pub(crate) fn new(admin_url: &str, name: &str) -> Result<Self> {
        let valid = name.starts_with(NAME_PREFIX)
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !valid {
            bail!("the benchmark database name must match {NAME_PREFIX}[a-z0-9_]*, got {name:?}");
        }
        let admin = Url::parse(admin_url).context("DATABASE_URL is not a URL")?;
        if admin.path().trim_start_matches('/') == name {
            bail!("the benchmark database {name:?} is the one DATABASE_URL names");
        }
        Ok(Self {
            admin_url: admin_url.to_owned(),
            name: name.to_owned(),
        })
    }

    /// The URL of the benchmark database.
    pub(crate) fn url(&self) -> Result<String> {
        let mut url = Url::parse(&self.admin_url).context("DATABASE_URL is not a URL")?;
        url.set_path(&format!("/{}", self.name));
        Ok(url.into())
    }

    async fn admin(&self) -> Result<PgConnection> {
        PgConnection::connect(&self.admin_url)
            .await
            .context("connecting to DATABASE_URL (is the dev Postgres up? `cargo xtask dev`)")
    }

    async fn exists(&self) -> Result<bool> {
        let mut admin = self.admin().await?;
        let found: Option<i32> = sqlx::query_scalar("SELECT 1 FROM pg_database WHERE datname = $1")
            .bind(&self.name)
            .fetch_optional(&mut admin)
            .await?;
        Ok(found.is_some())
    }

    /// Creates the database empty: one a previous run left (`--keep`, or an
    /// interrupted run) is dropped first, so every run measures a fresh load
    /// with no bench indexes.
    pub(crate) async fn create(&self) -> Result<()> {
        if self.exists().await? {
            self.drop().await?;
        }
        let mut admin = self.admin().await?;
        // The name passed `new`'s allow-list, so it is a plain identifier.
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {}", self.name)))
            .execute(&mut admin)
            .await
            .with_context(|| format!("creating database {}", self.name))?;
        Ok(())
    }

    /// Drops the database, disconnecting everyone still using it.
    pub(crate) async fn drop(&self) -> Result<()> {
        let mut admin = self.admin().await?;
        sqlx::query(AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        )))
        .execute(&mut admin)
        .await
        .with_context(|| format!("dropping database {}", self.name))?;
        Ok(())
    }
}
