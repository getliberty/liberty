//! Session-scoped single-daemon lease for `liberty shadow mirror`
//! (`LockClass::MirrorDaemon`). Held on a dedicated detached PostgreSQL
//! connection so dropping the lease closes the socket and immediately releases
//! the advisory lock even on crash or cancellation.
//! Human review: concurrency and session-scoped advisory locking.

use sqlx::{Connection as _, PgConnection};

use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::locks::{self, LockClass};
use crate::store::Store;

/// Session-scoped exclusive lease proving only one mirror daemon is active for
/// a dataset at any time. Dropping this handle closes the dedicated Postgres
/// connection so PostgreSQL immediately releases the advisory lock.
#[derive(Debug)]
pub struct MirrorDaemonLease {
    conn: Option<PgConnection>,
    dataset_id: i32,
}

impl MirrorDaemonLease {
    /// Explicitly unlocks `(MirrorDaemon, dataset_id)` and closes the dedicated
    /// PostgreSQL connection cleanly.
    pub async fn release(mut self) -> Result<(), StoreError> {
        let Some(mut conn) = self.conn.take() else {
            return Ok(());
        };
        let unlock =
            locks::release_session(&mut conn, LockClass::MirrorDaemon, self.dataset_id).await;
        let close = conn.close().await;
        unlock?;
        close?;
        Ok(())
    }
}

impl Store {
    /// Acquires the single-daemon session lease (`LockClass::MirrorDaemon`) for
    /// `ds` on a dedicated detached connection, failing immediately with
    /// [`StoreError::MirrorAlreadyRunning`] if another daemon already holds it.
    pub async fn acquire_mirror_lease(
        &self,
        ds: &DatasetHandle,
    ) -> Result<MirrorDaemonLease, StoreError> {
        let mut conn = self.pool.acquire().await?.detach();
        let acquired = match locks::try_take_session(&mut conn, LockClass::MirrorDaemon, ds.id)
            .await
        {
            Ok(acquired) => acquired,
            Err(err) => {
                if let Err(close_err) = conn.close().await {
                    tracing::debug!(%close_err, "closing mirror lease connection after lock error");
                }
                return Err(err.into());
            }
        };
        if !acquired {
            if let Err(close_err) = conn.close().await {
                tracing::debug!(%close_err, "closing unacquired mirror lease connection");
            }
            return Err(StoreError::MirrorAlreadyRunning(ds.scope.clone()));
        }
        Ok(MirrorDaemonLease {
            conn: Some(conn),
            dataset_id: ds.id,
        })
    }
}
