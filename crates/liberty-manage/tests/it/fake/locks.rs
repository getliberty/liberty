//! Concurrency in a test: a change a test holds open on its own
//! connection, and a call that must wait for it.

use std::fmt::Debug;
use std::time::Duration;

use sqlx::{PgConnection, Postgres, Transaction};

/// How long a test waits for a call to block behind its lock.
const WAIT: Duration = Duration::from_secs(30);

/// Runs `call` while `held` stays open, commits `held` once the call waits
/// on a lock it holds, and answers the call's outcome. Panics when the call
/// finishes without waiting (it did not take the lock) or does not block
/// within [`WAIT`].
pub(crate) async fn after_commit<T: Debug>(
    call: impl Future<Output = T>,
    mut held: Transaction<'static, Postgres>,
) -> T {
    let mut call = std::pin::pin!(call);
    tokio::select! {
        outcome = &mut call => panic!("the call finished without waiting on the held lock: {outcome:?}"),
        () = blocks_another(&mut held) => {}
    }
    held.commit().await.unwrap();
    call.await
}

/// Waits until another session waits on a lock `holder` holds (panics
/// after [`WAIT`]): the call under test has reached the lock.
async fn blocks_another(holder: &mut PgConnection) {
    tokio::time::timeout(WAIT, async {
        loop {
            // `pg_locks` is read live; `pg_stat_activity` would keep the
            // snapshot this transaction took first.
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks
                 WHERE NOT granted AND pg_backend_pid() = ANY(pg_blocking_pids(pid))",
            )
            .fetch_one(&mut *holder)
            .await
            .unwrap();
            if waiting > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no call blocked on the held lock within {WAIT:?}"));
}
