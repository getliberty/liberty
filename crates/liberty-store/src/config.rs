//! How the store connects and reads: typed configuration. Its values come
//! from `liberty_core::Limits` (the one home of every default:
//! `DatabaseLimits`, `ScanLimits`, `WriteLimits`), overridden by the
//! server's flags.

use std::time::Duration;

use liberty_core::{DatabaseLimits, HistoryLimits, Limits, ScanLimits, WriteLimits, fmt_redacted};

/// A `postgres://…` connection URL. It may carry a password, so `Debug`
/// never prints it (security audit 2026-12-03, SEC-10); only
/// [`DatabaseUrl::expose`] reads it, where the connection is made.
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseUrl(String);

impl DatabaseUrl {
    /// Wraps `url`; it is checked when the store connects.
    pub fn new(url: String) -> Self {
        Self(url)
    }

    /// The URL text, password included.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for DatabaseUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt_redacted("DatabaseUrl", f)
    }
}

impl std::str::FromStr for DatabaseUrl {
    type Err = std::convert::Infallible;

    fn from_str(url: &str) -> Result<Self, Self::Err> {
        Ok(Self(url.to_owned()))
    }
}

/// Everything [`Store::connect`](crate::Store::connect) needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreConfig {
    /// `postgres://…` URL of a UTF-8 PostgreSQL 18 database.
    pub database_url: DatabaseUrl,
    /// The pool's upper bound. Each in-flight query evaluation holds one
    /// connection for its snapshot, so this bounds concurrent evaluations
    /// together with the API's query limit (back-pressure: callers wait for
    /// a connection, the pool never grows past this).
    pub max_connections: u32,
    /// How long a caller waits for a pooled connection before failing.
    pub acquire_timeout: Duration,
    /// Read behaviour shared with [`Store::from_pool`](crate::Store::from_pool).
    pub options: StoreOptions,
}

/// Read and write behaviour, independent of how the pool was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreOptions {
    /// `statement_timeout` of every pooled connection (a session setting,
    /// applied by `Store::connect`, `connect_lazy` and `from_pool`;
    /// migrations run on a separate connection without it).
    pub statement_timeout: Duration,
    /// How long a query evaluation's snapshot transaction may sit idle
    /// between statements (`idle_in_transaction_session_timeout`, set per
    /// transaction): PostgreSQL ends the transaction of an evaluation that
    /// stalls, so a stuck caller cannot hold a snapshot (and its pooled
    /// connection) forever.
    pub idle_in_transaction_timeout: Duration,
    /// Whether scans push filters, order and slices into SQL.
    pub pushdown: PushdownMode,
    /// What one query evaluation may read (default
    /// `liberty_core::Limits::DEFAULT.scan`).
    pub scan: ScanLimits,
    /// Commit, sequencer and sweeper budgets and the write sessions'
    /// settings (default `liberty_core::Limits::DEFAULT.write`).
    pub write: WriteLimits,
    /// History maintenance and bounded event scan budgets
    /// (default `liberty_core::Limits::DEFAULT.history`).
    pub history: HistoryLimits,
}

impl StoreConfig {
    /// The pool `limits` describes (`max_connections`, `acquire_timeout`)
    /// over `database_url`, with `options`.
    pub const fn new(
        database_url: DatabaseUrl,
        limits: &DatabaseLimits,
        options: StoreOptions,
    ) -> Self {
        Self {
            database_url,
            max_connections: limits.max_connections,
            acquire_timeout: limits.acquire_timeout,
            options,
        }
    }
}

impl StoreOptions {
    /// The options of a store in tests and test harnesses:
    /// [`DatabaseLimits::TEST`], pushdown on.
    pub const TEST: Self = Self::of(&DatabaseLimits::TEST, PushdownMode::On);

    /// The statement and idle-in-transaction timeouts of `limits`, with
    /// `pushdown` and the default scan and write budgets.
    pub const fn of(limits: &DatabaseLimits, pushdown: PushdownMode) -> Self {
        Self {
            statement_timeout: limits.statement_timeout,
            idle_in_transaction_timeout: limits.idle_in_transaction_timeout,
            pushdown,
            scan: Limits::DEFAULT.scan,
            write: Limits::DEFAULT.write,
            history: Limits::DEFAULT.history,
        }
    }
}

/// Whether reads push work into SQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushdownMode {
    /// Push what the planner can express exactly.
    On,
    /// Fetch every visible document in scan order; the evaluator does the
    /// rest. The correctness reference for `On`.
    Off,
}

#[cfg(test)]
mod tests {
    use super::DatabaseUrl;

    #[test]
    fn the_database_password_is_never_printed() {
        let url: DatabaseUrl = "postgres://u:s3cret-pw@127.0.0.1:1/db".parse().unwrap();
        assert!(!format!("{url:?}").contains("s3cret-pw"));
        assert_eq!(url.expose(), "postgres://u:s3cret-pw@127.0.0.1:1/db");
    }
}
