//! Claim 4: when an autocommit statement's locks are released relative to
//! sending its result. The client reads the first row and then stops
//! reading; another session probes the advisory lock. (Claim 8 needs a
//! client that cannot be drained by a proxy: `claim8.rs`.)

use std::time::Duration;

use anyhow::{Result, anyhow};
use futures_util::TryStreamExt;
use sqlx::{Connection, PgConnection};

use crate::report::Verdict;
use crate::setup::BenchDb;

const KEY: i64 = 4_343;

/// Whether `KEY` is free (taken and released at once by `probe`).
async fn lock_free(probe: &mut PgConnection) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(KEY)
        .fetch_one(probe)
        .await?)
}

async fn wait_event(probe: &mut PgConnection, pid: i32) -> Result<String> {
    let event: Option<String> = sqlx::query_scalar(
        "SELECT coalesce(wait_event_type || ':' || wait_event, state) FROM pg_stat_activity WHERE pid = $1",
    )
    .bind(pid)
    .fetch_optional(probe)
    .await?;
    event.ok_or_else(|| anyhow!("backend {pid} is gone"))
}

/// A statement that takes the lock, then returns `rows` rows of 1 KB.
fn statement(rows: i64) -> String {
    format!(
        "WITH l AS MATERIALIZED (SELECT pg_advisory_xact_lock({KEY}))
         SELECT repeat('x', 1000) FROM l, generate_series(1, {rows})"
    )
}

/// Claim 4 (small result: committed and unlocked while the client has not
/// read it) and its boundary (large result: blocked in the send, still
/// locked).
pub(crate) async fn locks_and_sends(db: &BenchDb) -> Result<Verdict> {
    let mut probe = db.connect("bench-claim-probe").await?;
    // Small: 10 rows fit the server's output buffer.
    let mut small = db.connect("bench-claim-small").await?;
    let small_free = {
        let sql = statement(10);
        let mut rows = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql)).fetch(&mut small);
        rows.try_next()
            .await?
            .ok_or_else(|| anyhow!("no first row"))?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        lock_free(&mut probe).await?
    };
    small.close().await?;
    // Large: 500k rows of 1 KB cannot fit any buffer.
    let mut large = db.connect("bench-claim-large").await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut large)
        .await?;
    let sql = statement(500_000);
    let mut rows = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql)).fetch(&mut large);
    rows.try_next()
        .await?
        .ok_or_else(|| anyhow!("no first row"))?;
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    let blocked_in = wait_event(&mut probe, pid).await?;
    let large_free = lock_free(&mut probe).await?;
    let claim4 = format!(
        "10-row result: lock free while unread = {small_free}; 500k-row result: backend in {blocked_in}, lock free = {large_free}"
    );
    drop(rows);
    let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(&mut probe)
        .await?;
    drop(large);
    probe.close().await?;
    let claim4 = format!("{claim4}; terminated after = {terminated}");
    let v4 = if small_free && !large_free && blocked_in == "Client:ClientWrite" {
        Verdict::Pass(claim4)
    } else {
        Verdict::Fail(claim4)
    };
    Ok(v4)
}
