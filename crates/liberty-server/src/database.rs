//! Database flags shared by `serve` and `migrate` (each defaults to
//! `DatabaseLimits::DEFAULT`, the one home of the values), and management
//! service wiring.

use std::sync::Arc;

use anyhow::Context as _;
use clap::{ArgAction, Args};
use liberty_core::{DatabaseLimits, Limits, WriteLimits};
use liberty_manage::Service;
use liberty_manage::secrets::KeyProvider;
use liberty_store::{DatabaseUrl, PushdownMode, Store, StoreConfig, StoreOptions};

use crate::config::millis_or;

/// Bind the command pipeline once to this store and its sole scope issuer,
/// sealing with `keys` (front ends that seal take them, checked, from
/// `KeyFlags::service`).
pub(crate) fn management_service(
    store: &Store,
    limits: &Limits,
    keys: Option<Arc<dyn KeyProvider>>,
) -> anyhow::Result<Service> {
    let service = Service::for_store(store, limits.management)
        .context("management scope issuer already taken")?;
    Ok(match keys {
        Some(keys) => service.with_keys(keys),
        None => service,
    })
}

/// How to reach PostgreSQL and how to bound the work sent to it.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct DatabaseConfig {
    /// `postgres://user:password@host:port/database`. Set it in the
    /// environment: a flag's value is visible to every local user (`ps`).
    /// Never printed (`DatabaseUrl`).
    #[arg(long, env = "LIBERTY_DATABASE_URL", hide_env_values = true)]
    pub(crate) database_url: DatabaseUrl,
    /// Read pool size. GROQ queries evaluated at once (each holds one
    /// connection; more wait for a slot until the request timeout) are
    /// derived from it, less a reserve for the other endpoints and the
    /// export slots: `pool − max(2, pool / 8) − exports`, 24 of 32
    /// (`liberty_api::PoolPartition`).
    /// The node's connection budget is this plus its write pools; see
    /// [`node_connections`], where the arithmetic lives. Default:
    /// [`DatabaseLimits::max_connections`].
    #[arg(long, env = "LIBERTY_DB_MAX_CONNECTIONS", default_value_t = DEFAULT.max_connections)]
    pub(crate) db_max_connections: u32,
    /// Memory (MiB) all concurrent query evaluations may use together.
    /// Each query slot's evaluation gets an equal share, split between the
    /// documents it reads, what it builds, its result and its caches
    /// (`liberty_core::EvaluationMemory`, where the split is explained).
    /// It is a worst-case ceiling, not an allocation: memory is only used
    /// by queries that hold that much. Default: its share of the host's
    /// memory (its container limit, else physical RAM;
    /// `liberty_core::MemoryPlan`); `serve` logs the value it uses. Must
    /// be at least 1.
    #[arg(long, env = "LIBERTY_DB_QUERY_MEMORY_MIB")]
    pub(crate) db_query_memory_mib: Option<u64>,
    /// How long a request waits for a pooled connection before failing
    /// (back-pressure instead of an unbounded queue). Default:
    /// [`DatabaseLimits::acquire_timeout`].
    #[arg(long, env = "LIBERTY_DB_ACQUIRE_TIMEOUT_MS")]
    pub(crate) db_acquire_timeout_ms: Option<u64>,
    /// Server-side limit per SQL statement. Default:
    /// [`DatabaseLimits::statement_timeout`].
    #[arg(long, env = "LIBERTY_DB_STATEMENT_TIMEOUT_MS")]
    pub(crate) db_statement_timeout_ms: Option<u64>,
    /// How long a query's snapshot transaction may sit idle between
    /// statements before PostgreSQL ends it. `serve` refuses a value not
    /// above its query timeout, so only a stalled evaluation reaches it.
    /// Default: [`DatabaseLimits::idle_in_transaction_timeout`].
    #[arg(long, env = "LIBERTY_DB_IDLE_IN_TRANSACTION_TIMEOUT_MS")]
    pub(crate) db_idle_in_transaction_timeout_ms: Option<u64>,
    /// Push GROQ filters, order and slices into SQL. `false` scans and
    /// evaluates in memory (the differential baseline).
    #[arg(long, env = "LIBERTY_PUSHDOWN", action = ArgAction::Set, default_value_t = true)]
    pub(crate) pushdown: bool,
}

/// The default bounds.
const DEFAULT: DatabaseLimits = Limits::DEFAULT.database;

const MIB: u64 = 1024 * 1024;

/// The PostgreSQL connections one node opens at most: its read pool
/// (`read`, `--db-max-connections`), its commit pool
/// (`WriteLimits::commit_connections`) and its sequencer pool
/// (`WriteLimits::sequencer_connections`). Every connection is a backend
/// process (~10 MB). With the defaults, 32 + 8 + 4 = 44: two nodes (88)
/// fit PostgreSQL's default `max_connections` (100) less its
/// `superuser_reserved_connections` (3), leaving 9 for migrations and
/// psql (checked by a test below).
fn node_connections(read: u32, write: &WriteLimits) -> u32 {
    read.saturating_add(write.commit_connections)
        .saturating_add(write.sequencer_connections)
}

/// `LIBERTY_DB_QUERY_MEMORY_MIB` cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueryMemoryInvalid {
    /// `0` MiB would refuse every query that reads a document.
    Zero,
    /// The value in bytes does not fit in 64 bits.
    TooLarge(u64),
}

impl std::fmt::Display for QueryMemoryInvalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Zero => f.write_str(
                "LIBERTY_DB_QUERY_MEMORY_MIB is 0; set it to the MiB all queries may use together",
            ),
            Self::TooLarge(mib) => write!(
                f,
                "LIBERTY_DB_QUERY_MEMORY_MIB ({mib}) is too large: its bytes overflow 64 bits"
            ),
        }
    }
}

impl std::error::Error for QueryMemoryInvalid {}

impl DatabaseConfig {
    /// The store configuration these flags describe (each evaluation's
    /// scan share comes with the evaluation: `Store::open_source`).
    pub(crate) fn store_config(&self) -> StoreConfig {
        let limits = self.limits();
        let pushdown = if self.pushdown {
            PushdownMode::On
        } else {
            PushdownMode::Off
        };
        StoreConfig::new(
            self.database_url.clone(),
            &limits,
            StoreOptions::of(&limits, pushdown),
        )
    }

    /// The bounds these flags describe: each flag, else its default.
    pub(crate) fn limits(&self) -> DatabaseLimits {
        DatabaseLimits {
            max_connections: self.db_max_connections,
            acquire_timeout: millis_or(self.db_acquire_timeout_ms, DEFAULT.acquire_timeout),
            statement_timeout: millis_or(self.db_statement_timeout_ms, DEFAULT.statement_timeout),
            idle_in_transaction_timeout: millis_or(
                self.db_idle_in_transaction_timeout_ms,
                DEFAULT.idle_in_transaction_timeout,
            ),
        }
    }

    /// The store these flags describe, connected (every command's first
    /// step).
    pub(crate) async fn connect(&self) -> anyhow::Result<Store> {
        let config = self.store_config();
        tracing::info!(
            connections = node_connections(config.max_connections, &config.options.write),
            "database connections this node opens at most"
        );
        Store::connect(config)
            .await
            .context("cannot connect to the database (LIBERTY_DATABASE_URL)")
    }

    /// The query memory the operator set (`db_query_memory_mib`, in
    /// bytes), or `None` to leave it to the memory plan; or why the value
    /// is unusable.
    pub(crate) fn query_memory_override(&self) -> Result<Option<u64>, QueryMemoryInvalid> {
        match self.db_query_memory_mib {
            None => Ok(None),
            Some(0) => Err(QueryMemoryInvalid::Zero),
            Some(mib) => mib
                .checked_mul(MIB)
                .map(Some)
                .ok_or(QueryMemoryInvalid::TooLarge(mib)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use clap::Parser;
    use liberty_core::{DatabaseLimits, WriteLimits};

    use super::{DatabaseConfig, QueryMemoryInvalid};

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(flatten)]
        database: DatabaseConfig,
    }

    fn parse(args: &[&str]) -> DatabaseConfig {
        let url = ["liberty", "--database-url", "postgres://u@127.0.0.1:1/db"];
        Cli::try_parse_from(url.iter().chain(args))
            .unwrap()
            .database
    }

    /// The arithmetic of [`super::node_connections`]: two nodes with the
    /// defaults fit PostgreSQL's default `max_connections` (100) less its
    /// superuser reserve (3), with room for migrations and psql.
    #[test]
    fn two_default_nodes_fit_the_default_max_connections() {
        let node = super::node_connections(parse(&[]).db_max_connections, &WriteLimits::DEFAULT);
        assert_eq!(node, 44);
        assert!(2 * node + 5 <= 100 - 3, "two nodes and 5 spare connections");
    }

    /// Unset flags take `DatabaseLimits::DEFAULT`, the one home of the
    /// values; each flag overrides its own bound.
    #[test]
    fn unset_flags_take_the_core_defaults() {
        assert_eq!(parse(&[]).limits(), DatabaseLimits::DEFAULT);
        let set = parse(&[
            "--db-max-connections",
            "8",
            "--db-acquire-timeout-ms",
            "250",
            "--db-statement-timeout-ms",
            "1000",
            "--db-idle-in-transaction-timeout-ms",
            "120000",
        ]);
        let config = set.store_config();
        assert_eq!(config.max_connections, 8);
        assert_eq!(config.acquire_timeout, Duration::from_millis(250));
        assert_eq!(config.options.statement_timeout, Duration::from_secs(1));
        assert_eq!(
            config.options.idle_in_transaction_timeout,
            Duration::from_secs(120)
        );
    }

    #[test]
    fn the_flag_sets_the_query_memory_and_unset_leaves_it_to_the_plan() {
        assert_eq!(parse(&[]).query_memory_override(), Ok(None));
        let set = parse(&["--db-query-memory-mib", "96"]).query_memory_override();
        assert_eq!(set, Ok(Some(96 << 20)));
    }

    #[test]
    fn a_zero_or_overflowing_query_memory_budget_is_refused() {
        let zero = parse(&["--db-query-memory-mib", "0"]);
        assert_eq!(zero.query_memory_override(), Err(QueryMemoryInvalid::Zero));
        let huge = u64::MAX / 1024;
        let too_large = parse(&["--db-query-memory-mib", &huge.to_string()]);
        let error = too_large.query_memory_override().unwrap_err();
        assert_eq!(error, QueryMemoryInvalid::TooLarge(huge));
        assert!(error.to_string().contains("LIBERTY_DB_QUERY_MEMORY_MIB"));
    }
}
