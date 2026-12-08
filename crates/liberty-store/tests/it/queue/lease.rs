//! `liberty_write.sequence_led` (migration 0124) call by call: when a
//! cycle claims, renews, releases or defers to a dataset's sequencing
//! lease, that a deferral never waits for the lock, that a live lease is
//! never taken, that an expired one is, and that two nodes that both act
//! as leaders still stamp every commit once in hint order.

use std::time::Duration;

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::lead::{assert_log_in_hint_order, lock_waiters};
use crate::write::call::{Family, Write, commit_txn};
use crate::write::layout::dataset;

/// One cycle of `ds` as `node`, with a 30 s lease.
async fn cycle(conn: &mut PgConnection, ds: i32, node: Uuid, force: bool) -> (i64, String) {
    sqlx::query_as("SELECT stamped, lease FROM liberty_write.sequence_led($1, 10, $2, 30, $3)")
        .bind(ds)
        .bind(node)
        .bind(force)
        .fetch_one(conn)
        .await
        .unwrap()
}

/// Commits a create of document `txn` as transaction `txn`.
async fn create(db: &PgPool, ds: i32, txn: &str) {
    let mut conn = db.acquire().await.unwrap();
    let write = Write {
        op: "c",
        id: txn,
        expected: "",
    };
    commit_txn(&mut conn, ds, txn, &Family::default(), &[write])
        .await
        .unwrap();
}

/// The lease of `ds`: holder and expiry (Unix seconds).
async fn lease(db: &PgPool, ds: i32) -> Option<(Uuid, f64)> {
    sqlx::query_as(
        "SELECT node, extract(epoch FROM expires_at)::float8
           FROM public.sequencer_lease WHERE dataset_id = $1",
    )
    .bind(ds)
    .fetch_optional(db)
    .await
    .unwrap()
}

/// Gives `node` the lease of `ds` for `secs` (negative: already expired).
async fn lease_to(db: &PgPool, ds: i32, node: Uuid, secs: f64) {
    sqlx::query(
        "INSERT INTO public.sequencer_lease VALUES ($1, $2, clock_timestamp() + make_interval(secs => $3))
         ON CONFLICT (dataset_id) DO UPDATE SET node = EXCLUDED.node, expires_at = EXCLUDED.expires_at",
    )
    .bind(ds)
    .bind(node)
    .bind(secs)
    .execute(db)
    .await
    .unwrap();
}

/// A transaction holding `ds`'s sequencer lock, as a running cycle does.
async fn hold_lock(db: &PgPool, ds: i32) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(liberty_write.seq_lock_class(), $1)")
        .bind(ds)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// Runs a cycle of `ds` as `node` that has to wait for another cycle
/// (held by the test), and returns its outcome.
async fn contended_cycle(db: &PgPool, ds: i32, node: Uuid) -> (i64, String) {
    let held = hold_lock(db, ds).await;
    let mut conn = db.acquire().await.unwrap();
    let waiting = tokio::spawn(async move { cycle(&mut conn, ds, node, false).await });
    while lock_waiters(db, ds).await == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    held.rollback().await.unwrap();
    waiting.await.unwrap()
}

/// A cycle that ran alone stamps without claiming; one that waited for
/// another claims the lease; the holder renews it while it stamps,
/// releases it on the first empty cycle, and then runs as anyone does.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_waiting_cycle_claims_and_its_holder_renews_then_releases(db: PgPool) {
    let ds = dataset(&db).await;
    let (a, mut conn) = (Uuid::now_v7(), db.acquire().await.unwrap());
    create(&db, ds, "t1").await;
    assert_eq!(cycle(&mut conn, ds, a, false).await, (1, "none".into()));
    assert_eq!(lease(&db, ds).await, None);
    create(&db, ds, "t2").await;
    assert_eq!(contended_cycle(&db, ds, a).await, (1, "leading".into()));
    let (holder, first) = lease(&db, ds).await.unwrap();
    assert_eq!(holder, a);
    tokio::time::sleep(Duration::from_millis(20)).await;
    create(&db, ds, "t3").await;
    assert_eq!(cycle(&mut conn, ds, a, false).await, (1, "leading".into()));
    let (_, renewed) = lease(&db, ds).await.unwrap();
    assert!(renewed > first, "{renewed} not after {first}");
    assert_eq!(cycle(&mut conn, ds, a, false).await, (0, "released".into()));
    assert_eq!(lease(&db, ds).await, None);
    assert_eq!(cycle(&mut conn, ds, a, false).await, (0, "none".into()));
}

/// Another node's live lease: a cycle defers at once even while the lock
/// is held (it neither waits nor stamps); a forced one stamps but leaves
/// the lease where it is.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_follower_defers_without_waiting_and_never_takes_a_live_lease(db: PgPool) {
    let ds = dataset(&db).await;
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    lease_to(&db, ds, a, 30.0).await;
    create(&db, ds, "t1").await;
    let held = hold_lock(&db, ds).await;
    let mut conn = db.acquire().await.unwrap();
    let deferred = tokio::time::timeout(Duration::from_secs(2), cycle(&mut conn, ds, b, false));
    assert_eq!(deferred.await.unwrap(), (0, "deferred".into()));
    held.rollback().await.unwrap();
    assert_eq!(cycle(&mut conn, ds, b, true).await, (1, "none".into()));
    create(&db, ds, "t2").await;
    let held = hold_lock(&db, ds).await;
    let mut other = db.acquire().await.unwrap();
    let forced = tokio::spawn(async move { cycle(&mut other, ds, b, true).await });
    while lock_waiters(&db, ds).await == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    held.rollback().await.unwrap();
    assert_eq!(forced.await.unwrap(), (1, "none".into()));
    assert_eq!(lease(&db, ds).await.unwrap().0, a);
}

/// Lease expiry: a dead holder's expired lease defers nobody, and the next
/// cycle that has to wait takes it over.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_expired_lease_is_taken_over(db: PgPool) {
    let ds = dataset(&db).await;
    let (dead, b) = (Uuid::now_v7(), Uuid::now_v7());
    lease_to(&db, ds, dead, -1.0).await;
    create(&db, ds, "t1").await;
    let mut conn = db.acquire().await.unwrap();
    assert_eq!(cycle(&mut conn, ds, b, false).await, (1, "none".into()));
    assert_eq!(lease(&db, ds).await.unwrap().0, dead);
    create(&db, ds, "t2").await;
    assert_eq!(contended_cycle(&db, ds, b).await, (1, "leading".into()));
    assert_eq!(lease(&db, ds).await.unwrap().0, b);
}

/// Split brain: the lease holder and a forced node both drain one dataset
/// at once, three rows a cycle, over chains of four writes per document.
/// The sequencer lock still orders them: every commit is stamped once, in
/// hint order, without a gap.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn two_acting_leaders_stamp_each_commit_once_in_hint_order(db: PgPool) {
    let ds = dataset(&db).await;
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    lease_to(&db, ds, a, 30.0).await;
    let mut conn = db.acquire().await.unwrap();
    for round in 0..4 {
        for doc in 0..10 {
            let (id, txn) = (format!("d{doc}"), format!("r{round}-d{doc}"));
            let expected = if round == 0 {
                String::new()
            } else {
                format!("r{}-d{doc}", round - 1)
            };
            let op = if round == 0 { "c" } else { "u" };
            let write = Write {
                op,
                id: &id,
                expected: &expected,
            };
            commit_txn(&mut conn, ds, &txn, &Family::default(), &[write])
                .await
                .unwrap();
        }
    }
    let drain = |node: Uuid, force: bool| {
        let db = db.clone();
        async move {
            let mut conn = db.acquire().await.unwrap();
            loop {
                let (stamped, _) = sqlx::query_as::<_, (i64, String)>(
                    "SELECT stamped, lease FROM liberty_write.sequence_led($1, 3, $2, 30, $3)",
                )
                .bind(ds)
                .bind(node)
                .bind(force)
                .fetch_one(&mut *conn)
                .await
                .unwrap();
                if stamped == 0 {
                    return;
                }
            }
        }
    };
    tokio::join!(drain(a, false), drain(b, true));
    assert_log_in_hint_order(&db, ds, 40).await;
}
