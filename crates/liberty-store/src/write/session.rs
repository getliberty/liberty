//! The write path's own pools (W4 brief §2.2, §5.3): commits and the
//! sequencer each get a pool apart from the read pool, with their session
//! settings set at connect through the startup `options` (no round trip
//! per request). Both run at READ COMMITTED, which `commit_txn` and
//! `sequence` also assert (`OL901`), and with the `tcp_*` and
//! `transaction_timeout` settings of `WriteLimits::session`.

use std::time::Duration;

use log::LevelFilter;
use sqlx::ConnectOptions as _;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::Store;
use crate::config::StoreOptions;
use crate::pool::PoolStats;
use crate::write::CommitPool;
use crate::write::pool::lock_idle;

/// Which write-path pool.
#[derive(Debug, Clone, Copy)]
pub(crate) enum WritePool {
    /// `commit_txn` and its reads: waits at most `commit_lock_timeout`
    /// for a row or family lock, runs at most `commit_statement_timeout`.
    Commit,
    /// Sequencer cycles, the sweeper and notifies: waits at most
    /// `sequencer_lock_timeout` for another node's cycle.
    Sequencer,
}

/// The commit pool's name in database telemetry and PostgreSQL.
pub const COMMIT_POOL_NAME: &str = WritePool::Commit.name();

impl WritePool {
    /// Database application name, also used to attribute statement observations.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Commit => "liberty-write",
            Self::Sequencer => "liberty-seq",
        }
    }

    /// Opens the commit pool lazily, caching each connection's Postgres
    /// backend identity once on connect (`store/commit-backend-roundtrip`).
    pub(crate) fn open_commit(
        base: &PgConnectOptions,
        pool: &PgPoolOptions,
        options: &StoreOptions,
    ) -> CommitPool {
        let (connect, max) = Self::Commit.connect_options(base, options);
        CommitPool::new(connect, pool, max)
    }

    /// The pool, opening no connection until first used. `base` and
    /// `pool` are the read pool's connect and pool options; the size is
    /// the write path's own (`commit_connections`,
    /// `sequencer_connections`).
    pub(crate) fn open(
        self,
        base: &PgConnectOptions,
        pool: &PgPoolOptions,
        options: &StoreOptions,
    ) -> PgPool {
        let (connect, max) = self.connect_options(base, options);
        pool.clone().max_connections(max).connect_lazy_with(connect)
    }

    fn connect_options(
        self,
        base: &PgConnectOptions,
        options: &StoreOptions,
    ) -> (PgConnectOptions, u32) {
        let limits = options.write;
        let (statement_timeout, lock_timeout, max) = match self {
            Self::Commit => (
                limits.commit_statement_timeout,
                limits.commit_lock_timeout,
                limits.commit_connections,
            ),
            Self::Sequencer => (
                options.statement_timeout,
                limits.sequencer_lock_timeout,
                limits.sequencer_connections,
            ),
        };
        let session = limits.session;
        let connect = base
            .clone()
            .application_name(self.name())
            .options([
                ("statement_timeout", millis(statement_timeout)),
                ("lock_timeout", millis(lock_timeout)),
                (
                    "idle_in_transaction_session_timeout",
                    millis(options.idle_in_transaction_timeout),
                ),
                ("transaction_timeout", millis(session.transaction_timeout)),
                ("tcp_user_timeout", millis(session.tcp_user_timeout)),
                ("tcp_keepalives_idle", seconds(session.tcp_keepalives_idle)),
                (
                    "tcp_keepalives_interval",
                    seconds(session.tcp_keepalives_interval),
                ),
                ("default_transaction_isolation", "read committed".to_owned()),
                ("synchronous_commit", "on".to_owned()),
            ])
            .log_statements(LevelFilter::Off)
            .log_slow_statements(LevelFilter::Off, Duration::MAX);
        (connect, max)
    }
}

fn millis(duration: Duration) -> String {
    format!("{}ms", duration.as_millis())
}

fn seconds(duration: Duration) -> String {
    duration.as_secs().to_string()
}

fn clamp_u32(value: usize) -> u32 {
    #[expect(clippy::cast_possible_truncation, reason = "clamped to u32::MAX")]
    let clamped = value.min(u32::MAX as usize) as u32;
    clamped
}

impl Store {
    /// Point-in-time occupancy of the write-path commit connection pool
    /// (`used`, `idle`, `max`). `O(1)`.
    pub fn commit_pool_stats(&self) -> PoolStats {
        let inner = &self.writer.write_pool.0;
        let max = inner.max_connections;
        let available = clamp_u32(inner.permits.available_permits());
        let used = max.saturating_sub(available);
        let idle = clamp_u32(lock_idle(&inner.idle).len());
        PoolStats {
            used,
            idle,
            max,
            pending: 0,
        }
    }
}
