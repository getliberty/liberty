//! [`DatabaseLimits`]: the read pool and how long work may wait for a
//! connection, run in PostgreSQL and sit idle in a transaction. `liberty
//! serve`'s `--db-*` flags default from here, tests and harnesses take
//! [`DatabaseLimits::TEST`]; the store takes the values through its
//! `StoreConfig` and `StoreOptions`.

use std::time::Duration;

/// Bounds of the work a node sends to PostgreSQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DatabaseLimits {
    /// Read pool size. Each GROQ query evaluated at once holds one
    /// connection; the query slots are derived from it
    /// (`liberty_api::PoolPartition`). A node opens this plus its write
    /// pools (`WriteLimits::commit_connections`,
    /// `WriteLimits::sequencer_connections`): 32 + 8 + 4 = 44, so two nodes
    /// fit PostgreSQL's default `max_connections` (100) less its superuser
    /// reserve (3).
    pub max_connections: u32,
    /// How long a request waits for a pooled connection before failing
    /// (back-pressure instead of an unbounded queue).
    pub acquire_timeout: Duration,
    /// PostgreSQL's `statement_timeout` of every pooled connection.
    pub statement_timeout: Duration,
    /// How long a query's snapshot transaction may sit idle between
    /// statements before PostgreSQL ends it
    /// (`idle_in_transaction_session_timeout`). Above the request timeout
    /// (`HttpLimits::request_timeout`; the API state refuses a value within
    /// it), so only a stalled evaluation reaches it.
    pub idle_in_transaction_timeout: Duration,
}

impl DatabaseLimits {
    /// The defaults (`Limits::DEFAULT.database`).
    pub const DEFAULT: Self = Self {
        max_connections: 32,
        acquire_timeout: Duration::from_secs(5),
        statement_timeout: Duration::from_secs(30),
        idle_in_transaction_timeout: Duration::from_secs(90),
    };

    /// The bounds of a store in tests and test harnesses: a 5 s statement
    /// timeout, so a stuck statement fails its test in seconds, a pool of
    /// 16, and the default idle-in-transaction timeout, which is above the
    /// production request timeout, so the API state accepts it with any
    /// test's limits.
    pub const TEST: Self = Self {
        max_connections: 16,
        statement_timeout: Duration::from_secs(5),
        ..Self::DEFAULT
    };
}
