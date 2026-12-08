//! Two sessions against the write path's locks, interleaved
//! deterministically: session A holds its locks in an open transaction,
//! session B runs until PostgreSQL reports it waiting on a lock (or until
//! it finishes, which is then the failure), then A commits (review M4).

use std::time::{Duration, Instant};

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection, PgPool};
use tokio::task::JoinHandle;

use super::call::{Family, Write, commit_txn, sqlstate};
use super::layout::dataset;

/// Where session B stands once it can go no further.
#[derive(Debug, PartialEq, Eq)]
enum B {
    /// Waiting on a lock A holds.
    Blocked,
    /// Finished without waiting.
    Done,
}

/// The longest B may take to block or finish before the test fails.
const SETTLE: Duration = Duration::from_secs(10);

/// Runs `work` on a fresh connection and reports whether it blocked on a
/// lock (polling `pg_stat_activity` for its backend) or finished first.
async fn session_b<T, F>(
    pool: &PgPool,
    connect: &PgConnectOptions,
    work: impl FnOnce(PgConnection) -> F,
) -> (B, JoinHandle<T>)
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let mut conn = PgConnection::connect_with(connect).await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let handle = tokio::spawn(work(conn));
    let start = Instant::now();
    loop {
        if handle.is_finished() {
            return (B::Done, handle);
        }
        let waiting: bool = sqlx::query_scalar(
            "SELECT coalesce(bool_or(wait_event_type = 'Lock'), false)
               FROM pg_stat_activity WHERE pid = $1",
        )
        .bind(pid)
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting {
            return (B::Blocked, handle);
        }
        assert!(
            start.elapsed() < SETTLE,
            "session B neither blocked nor finished in {SETTLE:?}"
        );
        tokio::task::yield_now().await;
    }
}

/// A connection with an open transaction.
async fn begin(connect: &PgConnectOptions) -> PgConnection {
    let mut conn = PgConnection::connect_with(connect).await.unwrap();
    sqlx::raw_sql("BEGIN").execute(&mut conn).await.unwrap();
    conn
}

async fn commit(conn: &mut PgConnection) {
    sqlx::raw_sql("COMMIT").execute(conn).await.unwrap();
}

/// A created document `id` with no family to hold.
fn create(id: &str) -> Write<'_> {
    Write {
        op: "c",
        id,
        expected: "",
    }
}

async fn rows_of(pool: &PgPool, ds: i32) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM documents WHERE dataset_id = $1)
              + (SELECT count(*) FROM txn_index WHERE dataset_id = $1)
              + (SELECT count(*) FROM txn_pending WHERE dataset_id = $1)
              + (SELECT count(*) FROM txn_log WHERE dataset_id = $1)",
    )
    .bind(ds)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// H1: a dataset delete waits for a commit in flight and then refuses
/// (23503), so the commit's rows never outlive their dataset.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_dataset_delete_waits_for_a_commit_in_flight(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = pool.connect_with(connect.clone()).await.unwrap();
    let ds = dataset(&pool).await;
    let mut a = begin(&connect).await;
    commit_txn(&mut a, ds, "tx1", &Family::default(), &[create("a")])
        .await
        .unwrap();
    let (b, deleted) = session_b(&pool, &connect, move |mut conn| async move {
        sqlx::query("DELETE FROM datasets WHERE dataset_id = $1")
            .bind(ds)
            .execute(&mut conn)
            .await
            .map(|_| ())
    })
    .await;
    assert_eq!(b, B::Blocked, "the delete did not wait for the commit");
    commit(&mut a).await;
    assert_eq!(sqlstate(deleted.await.unwrap()), "23503");
    assert_eq!(rows_of(&pool, ds).await, 4);
}

/// H1: a commit that starts while a dataset is being deleted waits for the
/// delete and then finds no dataset (OL004), leaving nothing behind.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_commit_waits_for_a_dataset_delete(pool: PgPoolOptions, connect: PgConnectOptions) {
    let pool = pool.connect_with(connect.clone()).await.unwrap();
    let ds = dataset(&pool).await;
    let mut a = begin(&connect).await;
    sqlx::query("DELETE FROM datasets WHERE dataset_id = $1")
        .bind(ds)
        .execute(&mut a)
        .await
        .unwrap();
    let (b, committed) = session_b(&pool, &connect, move |mut conn| async move {
        commit_txn(&mut conn, ds, "tx1", &Family::default(), &[create("a")]).await
    })
    .await;
    assert_eq!(b, B::Blocked, "the commit did not wait for the delete");
    commit(&mut a).await;
    assert_eq!(sqlstate(committed.await.unwrap()), "OL004");
    assert_eq!(rows_of(&pool, ds).await, 0);
}

/// D1: two commits reusing one transaction id on disjoint documents. The
/// second waits on the first's `txn_index` key and then answers OL003
/// ("exists"), never a bare unique violation (audit `pg/txn-id-unique-race`).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_concurrent_duplicate_transaction_id_is_ol003(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = pool.connect_with(connect.clone()).await.unwrap();
    let ds = dataset(&pool).await;
    let mut a = begin(&connect).await;
    commit_txn(&mut a, ds, "tx1", &Family::default(), &[create("a")])
        .await
        .unwrap();
    let (b, second) = session_b(&pool, &connect, move |mut conn| async move {
        commit_txn(&mut conn, ds, "tx1", &Family::default(), &[create("b")]).await
    })
    .await;
    assert_eq!(
        b,
        B::Blocked,
        "the second commit did not reach the id claim"
    );
    commit(&mut a).await;
    assert_eq!(sqlstate(second.await.unwrap()), "OL003");
}

/// D2 contended: action B waits for action A's lock on family `g`; A adds
/// a member B never read, so B's re-check under the lock fails (OL001).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_contended_family_change_is_ol001(pool: PgPoolOptions, connect: PgConnectOptions) {
    let pool = pool.connect_with(connect.clone()).await.unwrap();
    let ds = dataset(&pool).await;
    let mut setup = pool.acquire().await.unwrap();
    commit_txn(&mut setup, ds, "tx0", &Family::default(), &[create("g")])
        .await
        .unwrap();
    let read = Family {
        bases: &["g"],
        read: &[("g", "tx0")],
    };
    let mut a = begin(&connect).await;
    commit_txn(&mut a, ds, "tx1", &read, &[create("versions.r.g")])
        .await
        .unwrap();
    let (b, action) = session_b(&pool, &connect, move |mut conn| async move {
        let read = Family {
            bases: &["g"],
            read: &[("g", "tx0")],
        };
        let update = Write {
            op: "u",
            id: "g",
            expected: "tx0",
        };
        commit_txn(&mut conn, ds, "tx2", &read, &[update]).await
    })
    .await;
    assert_eq!(
        b,
        B::Blocked,
        "the second action did not wait for the family lock"
    );
    commit(&mut a).await;
    assert_eq!(sqlstate(action.await.unwrap()), "OL001");
}

/// M2: a plain mutation that creates a member of a family an action holds
/// waits for the action, so the action's re-check stays true until it
/// commits; the mutation then commits on its own.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_plain_create_in_a_locked_family_waits(pool: PgPoolOptions, connect: PgConnectOptions) {
    let pool = pool.connect_with(connect.clone()).await.unwrap();
    let ds = dataset(&pool).await;
    let mut setup = pool.acquire().await.unwrap();
    commit_txn(&mut setup, ds, "tx0", &Family::default(), &[create("g")])
        .await
        .unwrap();
    let read = Family {
        bases: &["g"],
        read: &[("g", "tx0")],
    };
    let discard = Write {
        op: "d",
        id: "g",
        expected: "tx0",
    };
    let mut a = begin(&connect).await;
    commit_txn(&mut a, ds, "tx1", &read, &[discard])
        .await
        .unwrap();
    let (b, mutation) = session_b(&pool, &connect, move |mut conn| async move {
        commit_txn(
            &mut conn,
            ds,
            "tx2",
            &Family::default(),
            &[create("versions.r.g")],
        )
        .await
    })
    .await;
    assert_eq!(
        b,
        B::Blocked,
        "the plain create did not wait for the action"
    );
    commit(&mut a).await;
    mutation.await.unwrap().unwrap();
}
