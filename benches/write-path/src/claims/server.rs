//! Claims 2, 5, 6 and 7: a privilege, a WAL flush, HOT and the macOS
//! fsync method, each read from the running server.

use anyhow::Result;
use sqlx::{Connection, Executor};

use crate::report::Verdict;
use crate::scenarios::{Shape, per_transaction};
use crate::setup::BenchDb;

/// Claim 2: PUBLIC (so every application role) may execute it.
pub(crate) async fn insert_lsn_privilege(db: &BenchDb) -> Result<Verdict> {
    let mut conn = db.connect("bench-claim").await?;
    let public: bool =
        sqlx::query_scalar("SELECT has_function_privilege('public', 'pg_catalog.pg_current_wal_insert_lsn()', 'EXECUTE')")
            .fetch_one(&mut conn)
            .await?;
    conn.close().await?;
    let detail =
        format!("has_function_privilege(public, pg_current_wal_insert_lsn(), EXECUTE) = {public}");
    Ok(if public {
        Verdict::Pass(detail)
    } else {
        Verdict::Fail(detail)
    })
}

/// Claim 5: a notify-only transaction makes no WAL fsync of its own.
pub(crate) async fn notify_without_flush(db: &BenchDb, n: u32) -> Result<Verdict> {
    let notify = per_transaction(db, Shape::NotifyOnly, n).await?;
    let insert = per_transaction(db, Shape::InsertOnly, n).await?;
    let detail = format!(
        "{n} transactions each: notify-only {:.3} fsyncs and {:.0} WAL bytes per tx; insert {:.3} fsyncs per tx",
        notify.fsyncs, notify.bytes, insert.fsyncs
    );
    // Waiting for a flush would cost about one fsync per transaction (as the
    // insert shows); at most one in the whole run is a WAL page write-out.
    let notify_flushes = notify.fsyncs * f64::from(n);
    Ok(if notify_flushes <= 1.0 && insert.fsyncs >= 0.5 {
        Verdict::Pass(detail)
    } else {
        Verdict::Fail(detail)
    })
}

/// Claim 6: an update that leaves an expression index's value unchanged
/// but changes its column is not HOT (PG 11's HOT-for-expressions was
/// reverted); an update of an unindexed column is.
pub(crate) async fn no_hot_with_expression_index(db: &BenchDb) -> Result<Verdict> {
    let mut conn = db.connect("bench-claim").await?;
    let count = "SELECT pg_stat_get_xact_tuples_hot_updated('liberty_bench_probe.hot'::regclass)";
    conn.execute("BEGIN").await?;
    let start: i64 = sqlx::query_scalar(count).fetch_one(&mut conn).await?;
    conn.execute(
        "UPDATE liberty_bench_probe.hot SET body = jsonb_set(body, '{b}', '1') WHERE id <= 50",
    )
    .await?;
    let after_body: i64 = sqlx::query_scalar(count).fetch_one(&mut conn).await?;
    conn.execute("UPDATE liberty_bench_probe.hot SET other = 1 WHERE id > 50")
        .await?;
    let after_other: i64 = sqlx::query_scalar(count).fetch_one(&mut conn).await?;
    conn.execute("ROLLBACK").await?;
    conn.close().await?;
    let (body_hot, other_hot) = (after_body - start, after_other - after_body);
    let detail = format!(
        "50 updates of body (indexed value unchanged): {body_hot} HOT; 50 of an unindexed column: {other_hot} HOT"
    );
    Ok(if body_hot == 0 && other_hot > 0 {
        Verdict::Pass(detail)
    } else {
        Verdict::Fail(detail)
    })
}

/// Claim 7: only checkable where the server runs on macOS.
pub(crate) async fn fsync_writethrough(db: &BenchDb) -> Result<Verdict> {
    let mut conn = db.connect("bench-claim").await?;
    let (method, choices): (String, Vec<String>) =
        sqlx::query_as("SELECT setting, enumvals FROM pg_settings WHERE name = 'wal_sync_method'")
            .fetch_one(&mut conn)
            .await?;
    conn.close().await?;
    Ok(if choices.iter().any(|c| c == "fsync_writethrough") {
        Verdict::NotRun(format!(
            "the server offers fsync_writethrough (now {method}); F_FULLFSYNC itself is shown by `preflight`'s host pg_test_fsync timings"
        ))
    } else {
        Verdict::NotRun(format!(
            "the server is not on macOS (wal_sync_method {method}, choices {choices:?}); `preflight` runs pg_test_fsync on the host"
        ))
    })
}
