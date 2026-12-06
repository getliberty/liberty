//! How the primary pool is built: its sizing, the session settings of
//! every connection it opens, and crate-internal `sqlx` query decoding helpers.

use std::time::Duration;

use log::LevelFilter;
use sqlx::postgres::{PgArguments, PgConnectOptions, PgPoolOptions, PgRow};
use sqlx::{ConnectOptions as _, PgExecutor, Postgres};

use crate::config::{StoreConfig, StoreOptions};
use crate::error::StoreError;

/// Pool sizing and acquire timeout options from `config`.
pub(crate) fn pool_options(config: &StoreConfig) -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(config.max_connections)
        .acquire_timeout(config.acquire_timeout)
}

/// `base` plus the session settings every pooled connection runs with:
/// `statement_timeout` bounds every statement server-side (migrations lift
/// it on their own connection), and `application_name` names the server in
/// `pg_stat_activity`. Both sqlx statement logs are off (OBS-D4, plan §4):
/// sqlx's `sqlx::query` events format SQL text, and no log line or exported
/// record may carry SQL; statements are observed through the store's typed
/// statement catalog (`super::statement`) instead.
pub(crate) fn session(base: PgConnectOptions, options: &StoreOptions) -> PgConnectOptions {
    let timeout_ms = options.statement_timeout.as_millis();
    base.application_name("liberty")
        .options([("statement_timeout", format!("{timeout_ms}ms"))])
        .log_statements(LevelFilter::Off)
        .log_slow_statements(LevelFilter::Off, Duration::MAX)
}

/// Crate-internal helpers combining a typed `sqlx::query_as!` fetch with
/// [`TryFrom`] row decoding.
pub(crate) trait MapQueryExt<'q, R> {
    /// Fetches all rows and decodes each through `T::try_from`.
    async fn fetch_decoded_all<'e, T>(
        self,
        executor: impl PgExecutor<'e>,
    ) -> Result<Vec<T>, StoreError>
    where
        T: TryFrom<R, Error = StoreError>;

    /// Fetches an optional row and decodes it through `T::try_from`.
    async fn fetch_decoded_optional<'e, T>(
        self,
        executor: impl PgExecutor<'e>,
    ) -> Result<Option<T>, StoreError>
    where
        T: TryFrom<R, Error = StoreError>;
}

impl<'q, F, R> MapQueryExt<'q, R> for sqlx::query::Map<'q, Postgres, F, PgArguments>
where
    F: FnMut(PgRow) -> Result<R, sqlx::Error> + Send,
    R: Send + Unpin,
{
    async fn fetch_decoded_all<'e, T>(
        self,
        executor: impl PgExecutor<'e>,
    ) -> Result<Vec<T>, StoreError>
    where
        T: TryFrom<R, Error = StoreError>,
    {
        self.fetch_all(executor)
            .await?
            .into_iter()
            .map(T::try_from)
            .collect()
    }

    async fn fetch_decoded_optional<'e, T>(
        self,
        executor: impl PgExecutor<'e>,
    ) -> Result<Option<T>, StoreError>
    where
        T: TryFrom<R, Error = StoreError>,
    {
        self.fetch_optional(executor)
            .await?
            .map(T::try_from)
            .transpose()
    }
}

/// Crate-internal helper converting a `sqlx::query_scalar!(... RETURNING ...)`
/// into `Result<bool, StoreError>`.
pub(crate) trait ScalarQueryExt<'q, O> {
    /// Executes a `RETURNING` scalar query and returns whether a row was returned.
    async fn fetch_exists<'e>(self, executor: impl PgExecutor<'e>) -> Result<bool, StoreError>;
}

impl<'q, O> ScalarQueryExt<'q, O> for sqlx::query::QueryScalar<'q, Postgres, O, PgArguments>
where
    O: Send + Unpin,
    (O,): for<'r> sqlx::FromRow<'r, PgRow>,
{
    async fn fetch_exists<'e>(self, executor: impl PgExecutor<'e>) -> Result<bool, StoreError> {
        Ok(self.fetch_optional(executor).await?.is_some())
    }
}

/// Crate-internal helper returning the affected-row count of a `sqlx::query!`
/// mutation as `Result<u64, StoreError>`.
pub(crate) trait ExecQueryExt<'q> {
    /// Executes the statement and returns `rows_affected()`.
    async fn execute_affected<'e>(self, executor: impl PgExecutor<'e>) -> Result<u64, StoreError>;
}

impl<'q> ExecQueryExt<'q> for sqlx::query::Query<'q, Postgres, PgArguments> {
    async fn execute_affected<'e>(self, executor: impl PgExecutor<'e>) -> Result<u64, StoreError> {
        Ok(self.execute(executor).await?.rows_affected())
    }
}
