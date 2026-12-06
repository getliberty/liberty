//! Write-path connection pool (`WritePool::Commit`) that caches each physical
//! connection's Postgres [`Backend`] `(pid, backend_start)` once on connect
//! (`store/commit-backend-roundtrip`). Human review: transactions & concurrency.
//!
//! - **Never stale across reconnects:** `(PgConnection, Backend)` are created
//!   together in `open_fresh` via `PgConnection::connect_with` + one
//!   `Backend::of`. Reconnects always fetch a fresh `Backend`.
//! - **Fail-safe discard on drop:** [`WriteConn`] drops `live` (closing the
//!   socket) before releasing `permit`; only explicit [`WriteConn::keep`]
//!   after a clean statement or completed transaction returns it to `idle`.
//! - **No deadlock at `commit_connections == 1`:** callers drop `WriteConn`
//!   before `outcome::settle` or `call::txn_exists` and between `prepare` and
//!   `write`.
//! - **Liveness:** expired connections (`max_lifetime`/`idle_timeout`) are
//!   dropped; connections idle `>= IDLE_PING_AFTER` are pinged before reuse;
//!   active write traffic pays zero `ping` and zero `Backend::of` round trips.

use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sqlx::Connection as _;
use sqlx::PgConnection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::error::StoreError;
use crate::write::CommitError;
use crate::write::commit::Backend;

/// Converts a pool-acquire [`sqlx::Error`] into any write-path error type.
pub(crate) trait FromPoolError {
    fn from_pool_error(error: sqlx::Error) -> Self;
}

impl FromPoolError for sqlx::Error {
    fn from_pool_error(error: sqlx::Error) -> Self {
        error
    }
}

impl FromPoolError for StoreError {
    fn from_pool_error(error: sqlx::Error) -> Self {
        Self::from(error)
    }
}

impl FromPoolError for CommitError {
    fn from_pool_error(error: sqlx::Error) -> Self {
        Self::from(StoreError::from(error))
    }
}

/// Idle connections older than this are pinged before reuse.
const IDLE_PING_AFTER: Duration = Duration::from_secs(30);

/// Pool of write connections pairing each [`PgConnection`] with its [`Backend`].
#[derive(Clone)]
pub(crate) struct CommitPool(pub(super) Arc<CommitPoolInner>);

pub(super) struct CommitPoolInner {
    connect: PgConnectOptions,
    pub(super) max_connections: u32,
    pub(super) permits: Arc<Semaphore>,
    pub(super) idle: Mutex<Vec<IdleConn>>,
    acquire_timeout: Duration,
    idle_timeout: Option<Duration>,
    max_lifetime: Option<Duration>,
}

struct LiveConn {
    conn: PgConnection,
    backend: Backend,
    created_at: Instant,
}

pub(super) struct IdleConn {
    live: LiveConn,
    idle_since: Instant,
}

/// One leased write connection and its cached Postgres [`Backend`].
/// Field order is load-bearing: `live` drops before `permit` is released.
pub(crate) struct WriteConn {
    live: LiveConn,
    pool: Arc<CommitPoolInner>,
    permit: OwnedSemaphorePermit,
}

impl fmt::Debug for CommitPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let idle = lock_idle(&self.0.idle).len();
        f.debug_struct("CommitPool")
            .field("max_connections", &self.0.max_connections)
            .field("idle", &idle)
            .field("available_permits", &self.0.permits.available_permits())
            .finish()
    }
}

impl CommitPool {
    /// Creates a lazy pool opening at most `max_connections` connections on
    /// demand, inheriting timeout and lifetime limits from `pooling`.
    pub(crate) fn new(
        connect: PgConnectOptions,
        pooling: &PgPoolOptions,
        max_connections: u32,
    ) -> Self {
        Self(Arc::new(CommitPoolInner {
            connect,
            max_connections,
            permits: Arc::new(Semaphore::new(max_connections as usize)),
            idle: Mutex::new(Vec::with_capacity(max_connections as usize)),
            acquire_timeout: pooling.get_acquire_timeout(),
            idle_timeout: pooling.get_idle_timeout(),
            max_lifetime: pooling.get_max_lifetime(),
        }))
    }

    /// Acquires a write connection and its cached [`Backend`]. Reuses the most
    /// recently returned warm connection (`O(1)`, zero DB round trips on active
    /// traffic) or opens a new connection and queries `Backend::of` once.
    pub(crate) async fn acquire(&self) -> Result<WriteConn, sqlx::Error> {
        self.acquire_inner(true).await
    }

    /// Opens a brand-new write connection bypassing the idle stack (used to
    /// recover cleanly if `BEGIN` encounters a stale idle TCP socket).
    pub(crate) async fn acquire_fresh(&self) -> Result<WriteConn, sqlx::Error> {
        self.acquire_inner(false).await
    }

    async fn acquire_inner(&self, reuse_idle: bool) -> Result<WriteConn, sqlx::Error> {
        let deadline = Instant::now() + self.0.acquire_timeout;
        let permit = self.acquire_permit(deadline).await?;
        if reuse_idle {
            while let Some(mut idle) = pop_idle(&self.0.idle) {
                if self.is_expired(&idle) {
                    continue;
                }
                if idle.idle_since.elapsed() >= IDLE_PING_AFTER {
                    match timeout_pool(deadline, idle.live.conn.ping()).await? {
                        Ok(()) => {}
                        Err(error) => {
                            tracing::debug!(%error, "discarding dead idle write connection");
                            continue;
                        }
                    }
                }
                return Ok(WriteConn {
                    live: idle.live,
                    pool: Arc::clone(&self.0),
                    permit,
                });
            }
        }
        let live = Box::pin(open_fresh(&self.0.connect, deadline)).await?;
        Ok(WriteConn {
            live,
            pool: Arc::clone(&self.0),
            permit,
        })
    }

    /// Runs `f` on one leased write connection and returns the connection to
    /// the idle stack only if `f` succeeds.
    pub(crate) async fn run<T, E>(
        &self,
        f: impl AsyncFnOnce(&mut PgConnection) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: FromPoolError,
    {
        let mut conn = self.acquire().await.map_err(E::from_pool_error)?;
        let out = f(&mut conn).await?;
        conn.keep();
        Ok(out)
    }

    async fn acquire_permit(&self, deadline: Instant) -> Result<OwnedSemaphorePermit, sqlx::Error> {
        let permit = timeout_pool(deadline, Arc::clone(&self.0.permits).acquire_owned()).await?;
        match permit {
            Ok(permit) => Ok(permit),
            Err(error) => {
                tracing::debug!(%error, "write pool semaphore closed");
                Err(sqlx::Error::PoolClosed)
            }
        }
    }

    fn is_expired(&self, idle: &IdleConn) -> bool {
        self.0
            .idle_timeout
            .is_some_and(|max| idle.idle_since.elapsed() >= max)
            || self
                .0
                .max_lifetime
                .is_some_and(|max| idle.live.created_at.elapsed() >= max)
    }
}

impl WriteConn {
    /// The Postgres backend identity cached when this connection opened.
    pub(crate) const fn backend(&self) -> Backend {
        self.live.backend
    }

    /// Returns this healthy, idle connection to the pool before releasing its
    /// permit so the next waiter immediately reuses it.
    pub(crate) fn keep(self) {
        let Self { live, pool, permit } = self;
        let expired = pool
            .max_lifetime
            .is_some_and(|max| live.created_at.elapsed() >= max);
        if !expired {
            let mut idle = lock_idle(&pool.idle);
            if idle.len() < pool.max_connections as usize {
                idle.push(IdleConn {
                    live,
                    idle_since: Instant::now(),
                });
                drop(idle);
                drop(permit);
                return;
            }
        }
        drop(live);
        drop(permit);
    }

    /// Detaches the underlying connection and its backend from the pool,
    /// releasing the pool permit immediately (tests).
    #[cfg(test)]
    pub(crate) fn detach(self) -> (PgConnection, Backend) {
        let Self { live, permit, .. } = self;
        drop(permit);
        (live.conn, live.backend)
    }
}

impl Deref for WriteConn {
    type Target = PgConnection;

    fn deref(&self) -> &Self::Target {
        &self.live.conn
    }
}

impl DerefMut for WriteConn {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.live.conn
    }
}

async fn timeout_pool<T>(
    deadline: Instant,
    fut: impl std::future::Future<Output = T>,
) -> Result<T, sqlx::Error> {
    match tokio::time::timeout_at(deadline, fut).await {
        Ok(value) => Ok(value),
        Err(elapsed) => {
            tracing::debug!(%elapsed, "write pool operation timed out");
            Err(sqlx::Error::PoolTimedOut)
        }
    }
}

async fn open_fresh(
    connect: &PgConnectOptions,
    deadline: Instant,
) -> Result<LiveConn, sqlx::Error> {
    let mut conn = timeout_pool(deadline, PgConnection::connect_with(connect)).await??;
    let backend = timeout_pool(deadline, Backend::of(&mut conn)).await??;
    Ok(LiveConn {
        conn,
        backend,
        created_at: Instant::now(),
    })
}

fn pop_idle(idle: &Mutex<Vec<IdleConn>>) -> Option<IdleConn> {
    lock_idle(idle).pop()
}

pub(super) fn lock_idle(idle: &Mutex<Vec<IdleConn>>) -> std::sync::MutexGuard<'_, Vec<IdleConn>> {
    match idle.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    use super::*;

    #[sqlx::test(migrations = false)]
    async fn keep_caps_idle_pool_at_max_connections_and_drops_expired(
        _pool: PgPoolOptions,
        connect: PgConnectOptions,
    ) {
        let opts = PgPoolOptions::new().acquire_timeout(Duration::from_secs(5));
        let pool = CommitPool::new(connect.clone(), &opts, 1);

        let c1 = pool.acquire().await.unwrap();
        c1.keep();
        assert_eq!(lock_idle(&pool.0.idle).len(), 1);

        // `acquire_fresh` bypasses the idle stack; returning it must never grow
        // `idle` past `max_connections`.
        let c2 = pool.acquire_fresh().await.unwrap();
        c2.keep();
        assert_eq!(lock_idle(&pool.0.idle).len(), 1);

        let expired_opts = PgPoolOptions::new()
            .acquire_timeout(Duration::from_secs(5))
            .max_lifetime(Some(Duration::ZERO));
        let expired_pool = CommitPool::new(connect, &expired_opts, 1);
        let c3 = expired_pool.acquire().await.unwrap();
        c3.keep();
        assert_eq!(lock_idle(&expired_pool.0.idle).len(), 0);
        assert_eq!(expired_pool.0.permits.available_permits(), 1);
    }
}
