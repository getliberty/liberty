//! [`WriteLimits`]: one mutation request, the commit around it, the
//! sequencer and sweeper, and the database sessions the write path holds.
//! Values include Sanity's documented limits, which are unverified
//! until the reference-oracle `limits` cases are recorded.

use std::time::Duration;

use crate::timing::{Backoff, Jitter};

/// Budgets of the write path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
///
/// The size of a mutate or actions request body is
/// `RequestLimits.mutate_body_bytes`, its one home (and its CLI flag).
pub struct WriteLimits {
    /// Documents one delete- or patch-by-query mutation may select
    /// (Sanity: 10,000).
    pub max_delete_by_query: usize,
    /// Commits in flight on one node, all datasets together: the size of
    /// its commit pool (`liberty-write`) and of the semaphore that admits
    /// commits; beyond it a request is shed with 429 before its body is
    /// read. The node's connection arithmetic is in the server's
    /// `database` module.
    pub commit_connections: u32,
    /// Commits in flight per dataset on one node (Sanity: 100 concurrent
    /// mutations per dataset); beyond it a request is shed with 429.
    pub max_concurrent_commits_per_dataset: usize,
    /// Times an internal revision race (`OL001` without a client
    /// precondition) goes back to the read step before the request
    /// answers `transactionConflictError`. The last
    /// attempt of an actions request locks its families before it reads
    /// (the store's `write::commit::locked`), so with 0 every actions
    /// commit is pessimistic.
    pub commit_retries: u8,
    /// The pause before each of those re-reads, drawn at random so two
    /// commits that invalidated each other do not re-read in lockstep
    /// (review S8): mutations, actions and release publishes alike.
    pub commit_retry_pause: Backoff,
    /// `lock_timeout` of a commit statement: a commit waits at most this
    /// long for a row or family lock, then answers
    /// `transactionConflictError` (W4 brief §5.3, audit
    /// `pg/write-lock-timeout`).
    pub commit_lock_timeout: Duration,
    /// `statement_timeout` of a commit session: a `commit_txn` (or its
    /// read step) that runs longer is cancelled and answers like a lock
    /// timeout (review S9).
    pub commit_statement_timeout: Duration,
    /// How long a commit whose connection was lost waits for its backend,
    /// once terminated, to exit before it answers that the outcome is
    /// unknown (503; review S2).
    pub commit_outcome_wait: Duration,
    /// Bytes of stored documents one commit may read to plan (the named
    /// ones, then those its selections pick) plus the bytes it writes;
    /// past it the request is the client's 400, refused as rows arrive
    /// (review S6). Unverified against Sanity.
    pub max_commit_bytes: usize,
    /// Planning work (request plus stored bodies, in bytes) up to which a
    /// commit plans on the runtime thread; above it, in `spawn_blocking`
    /// (W4 brief §3.2; W10 measures and sets it).
    pub inline_plan_bytes: usize,
    /// Pending transactions one sequencer cycle stamps
    /// (`liberty_write.sequence($ds, sequencer_batch)`).
    pub sequencer_batch: u16,
    /// Connections of a node's sequencer pool (sequencer and sweeper),
    /// apart from the request pool so commits cannot starve stamping.
    pub sequencer_connections: u32,
    /// `lock_timeout` of a sequencer cycle waiting for another node's
    /// cycle of the same dataset.
    pub sequencer_lock_timeout: Duration,
    /// How long a node's claim to lead a busy dataset's sequencing lasts
    /// unless a stamping cycle renews it. While it lasts the other nodes
    /// leave their commits to the leader instead of queueing behind its
    /// cycles (decision 2026-12-18-lead-busy-dataset-sequencing). Longer
    /// than a normal cycle; after the leader dies, its commits are stamped
    /// by the sweeper until it lapses.
    pub sequencer_lease: Duration,
    /// A dataset's sequencer worker that had nothing to do for this long
    /// exits (memory stays O(active datasets)).
    pub sequencer_idle_exit: Duration,
    /// How often every node's sweeper looks for unstamped transactions.
    pub sweeper_period: Duration,
    /// The age of a dataset's oldest pending transaction at which the
    /// sweeper runs a cycle for it (a node that committed it may be gone).
    pub sweeper_age: Duration,
    /// The pending age above which the sweeper alerts (not a readiness
    /// probe).
    pub pending_alert_age: Duration,
    /// Session settings of every write-path connection: a dead peer is
    /// detected within seconds and no transaction outlives
    /// `transaction_timeout`.
    pub session: SessionLimits,
}

/// Per-session PostgreSQL settings of the write path:
/// `tcp_user_timeout`, `tcp_keepalives_idle`, `tcp_keepalives_interval`,
/// `transaction_timeout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionLimits {
    /// `tcp_user_timeout`: unacknowledged data older than this drops the
    /// connection.
    pub tcp_user_timeout: Duration,
    /// `tcp_keepalives_idle`.
    pub tcp_keepalives_idle: Duration,
    /// `tcp_keepalives_interval`.
    pub tcp_keepalives_interval: Duration,
    /// `transaction_timeout` of application roles.
    pub transaction_timeout: Duration,
}

impl WriteLimits {
    /// Maximum wait for each schema migration lock. A queued exclusive
    /// lock blocks later readers even before the migration acquires it.
    pub const MIGRATION_LOCK_TIMEOUT: Duration = Duration::from_millis(250);
    /// Delays between migration attempts after PostgreSQL refuses a lock.
    pub const MIGRATION_RETRY_DELAYS: &'static [Duration] =
        &[Duration::from_millis(250), Duration::from_millis(500)];

    /// The defaults (`Limits::DEFAULT.write`).
    pub const DEFAULT: Self = Self {
        max_delete_by_query: 10_000,
        commit_connections: 8,
        max_concurrent_commits_per_dataset: 100,
        commit_retries: 3,
        commit_retry_pause: Backoff::doubling(Duration::from_millis(20), Duration::from_millis(20))
            .with_jitter(Jitter::Full),
        commit_lock_timeout: Duration::from_secs(2),
        commit_statement_timeout: Duration::from_secs(10),
        commit_outcome_wait: Duration::from_secs(5),
        max_commit_bytes: 64 * 1024 * 1024,
        inline_plan_bytes: 64 * 1024,
        sequencer_batch: 5_000,
        sequencer_connections: 4,
        sequencer_lock_timeout: Duration::from_secs(5),
        sequencer_lease: Duration::from_millis(500),
        sequencer_idle_exit: Duration::from_secs(60),
        sweeper_period: Duration::from_millis(250),
        sweeper_age: Duration::from_millis(200),
        pending_alert_age: Duration::from_secs(2),
        session: SessionLimits::DEFAULT,
    };
}

impl SessionLimits {
    /// The defaults (`Limits::DEFAULT.write.session`).
    pub const DEFAULT: Self = Self {
        tcp_user_timeout: Duration::from_secs(5),
        tcp_keepalives_idle: Duration::from_secs(5),
        tcp_keepalives_interval: Duration::from_secs(2),
        transaction_timeout: Duration::from_secs(60),
    };
}
