//! What became of a commit whose connection failed after `commit_txn` was
//! sent (C2, review S2). The statement may still be running on its
//! backend, so a lookup alone could answer "not committed" just before it
//! commits. Instead the backend is terminated from another connection,
//! its exit awaited (bounded by `WriteLimits::commit_outcome_wait`), and
//! only then is the transaction id looked up: the answer is final.
//! Human review: transactions and concurrency (it terminates a backend).

use std::time::Duration;

use liberty_core::TransactionId;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::write::CommitPool;

/// The backend a commit statement runs on: its pid and start time, so a
/// pid reused by a later backend is never terminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Backend {
    pid: i32,
    started: OffsetDateTime,
}

impl Backend {
    /// The backend of `conn`: one round trip.
    pub(crate) async fn of(conn: &mut PgConnection) -> Result<Self, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT pid AS "pid!", backend_start AS "started!"
                 FROM pg_stat_get_activity(pg_backend_pid())"#
        )
        .fetch_one(conn)
        .await?;
        Ok(Self {
            pid: row.pid,
            started: row.started,
        })
    }
}

/// The settled outcome of a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The dataset holds the transaction, written by this commit (its
    /// `committed_at` is this plan's).
    Committed,
    /// The dataset holds the id, written by another request.
    TakenByAnother,
    /// Nothing was written: planning again is safe.
    NotCommitted,
}

/// Why the outcome could not be settled.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Unsettled {
    /// The backend was still there after the wait.
    #[error("backend {pid} did not exit within {wait:?}")]
    BackendAlive {
        /// The backend's pid.
        pid: i32,
        /// How long was waited.
        wait: Duration,
    },
    /// A statement of the settling failed.
    #[error("settling the commit outcome: {0}")]
    Database(#[from] sqlx::Error),
}

/// Settles the outcome of transaction `txn` of dataset `ds`, planned at
/// `at`, whose statement ran on `backend`: terminate, await the exit,
/// look up. O(wait / poll interval) round trips at worst.
pub(crate) async fn settle(
    pool: &CommitPool,
    backend: Backend,
    ds: i32,
    txn: &TransactionId,
    at: OffsetDateTime,
    wait: Duration,
) -> Result<Outcome, Unsettled> {
    terminate(pool, backend, wait).await?;
    lookup(pool, ds, txn, at).await
}

/// The first and the longest pause between two looks at the backend.
const POLL: (Duration, Duration) = (Duration::from_millis(2), Duration::from_millis(100));

/// Terminates `backend` and waits until it is gone, so its transaction
/// committed or rolled back for good.
async fn terminate(pool: &CommitPool, backend: Backend, wait: Duration) -> Result<(), Unsettled> {
    let Backend { pid, started } = backend;
    let deadline = tokio::time::Instant::now() + wait;
    let mut pause = POLL.0;
    let mut conn = pool.acquire().await?;
    sqlx::query_scalar!(
        r#"SELECT pg_terminate_backend(pid) AS "signalled!"
             FROM pg_stat_get_activity($1) WHERE backend_start = $2"#,
        pid,
        started,
    )
    .fetch_optional(&mut *conn)
    .await?;
    conn.keep();
    loop {
        let mut conn = pool.acquire().await?;
        let alive = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM pg_stat_get_activity($1)
                               WHERE backend_start = $2) AS "alive!""#,
            pid,
            started,
        )
        .fetch_one(&mut *conn)
        .await?;
        conn.keep();
        if !alive {
            return Ok(());
        }
        if tokio::time::Instant::now() + pause > deadline {
            return Err(Unsettled::BackendAlive { pid, wait });
        }
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(POLL.1);
    }
}

async fn lookup(
    pool: &CommitPool,
    ds: i32,
    txn: &TransactionId,
    at: OffsetDateTime,
) -> Result<Outcome, Unsettled> {
    // Compared in SQL, at the column's precision.
    let mut conn = pool.acquire().await?;
    let mine = sqlx::query_scalar!(
        r#"SELECT committed_at = $3 AS "mine!"
             FROM public.txn_index WHERE dataset_id = $1 AND txn_id = $2"#,
        ds,
        txn.as_str(),
        at,
    )
    .fetch_optional(&mut *conn)
    .await?;
    conn.keep();
    Ok(match mine {
        None => Outcome::NotCommitted,
        Some(true) => Outcome::Committed,
        Some(false) => Outcome::TakenByAnother,
    })
}
