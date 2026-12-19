//! Claims 1 and 3: a waiter on an advisory lock sees the holder's rows
//! (visibility precedes lock release), and only if the read is a new
//! statement of a VOLATILE function (fresh snapshot per statement).

use std::time::Duration;

use anyhow::Result;
use sqlx::{Connection, Executor};

use crate::report::Verdict;
use crate::setup::BenchDb;

const KEY: i64 = 4_242;

/// Claim 3, with its counter-examples: one session holds the lock and has
/// inserted a row; three sessions wait on the lock (a VOLATILE function, a
/// STABLE one, a single-statement CTE); the holder commits.
pub(crate) async fn fresh_snapshot(db: &BenchDb) -> Result<Verdict> {
    let mut holder = db.connect("bench-claim-holder").await?;
    holder.execute("TRUNCATE liberty_bench_probe.seen").await?;
    holder.execute("BEGIN").await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(KEY)
        .execute(&mut holder)
        .await?;
    holder
        .execute("INSERT INTO liberty_bench_probe.seen VALUES (1)")
        .await?;
    let mut waiters = Vec::new();
    for sql in [
        "SELECT liberty_bench_probe.locked_count($1)",
        "SELECT liberty_bench_probe.locked_count_stable($1)",
        "WITH l AS MATERIALIZED (SELECT pg_advisory_xact_lock($1))
         SELECT (SELECT count(*) FROM liberty_bench_probe.seen) FROM l",
    ] {
        let mut conn = db.connect("bench-claim-waiter").await?;
        waiters.push(tokio::spawn(async move {
            let seen: i64 = sqlx::query_scalar(sql)
                .bind(KEY)
                .fetch_one(&mut conn)
                .await?;
            conn.close().await?;
            anyhow::Ok(seen)
        }));
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    holder.execute("COMMIT").await?;
    holder.close().await?;
    let mut seen = Vec::new();
    for waiter in waiters {
        seen.push(waiter.await??);
    }
    let detail = format!(
        "after the wait: VOLATILE function saw {}, STABLE {}, one-statement CTE {}",
        seen[0], seen[1], seen[2]
    );
    Ok(if seen == [1, 0, 0] {
        Verdict::Pass(detail)
    } else {
        Verdict::Fail(detail)
    })
}

/// Claim 1: `sessions` × `calls` racing calls of the lock-read-insert
/// pattern; any duplicate max (a primary-key violation) disproves it.
pub(crate) async fn visible_before_release(
    db: &BenchDb,
    sessions: usize,
    calls: u32,
) -> Result<Verdict> {
    let mut admin = db.connect("bench-claim-admin").await?;
    admin.execute("TRUNCATE liberty_bench_probe.seen").await?;
    let mut tasks = Vec::new();
    for _ in 0..sessions {
        let mut conn = db.connect("bench-claim-racer").await?;
        tasks.push(tokio::spawn(async move {
            let mut duplicates = 0_u64;
            for _ in 0..calls {
                match sqlx::query("SELECT liberty_bench_probe.next($1)")
                    .bind(KEY)
                    .execute(&mut conn)
                    .await
                {
                    Ok(_) => {}
                    Err(error)
                        if error
                            .as_database_error()
                            .and_then(sqlx::error::DatabaseError::code)
                            .as_deref()
                            == Some("23505") =>
                    {
                        duplicates += 1;
                    }
                    Err(error) => return Err(anyhow::Error::new(error).context("racing next()")),
                }
            }
            conn.close().await?;
            Ok(duplicates)
        }));
    }
    let mut duplicates = 0;
    for task in tasks {
        duplicates += task.await??;
    }
    let (count, max): (i64, i64) =
        sqlx::query_as("SELECT count(*), coalesce(max(n), 0) FROM liberty_bench_probe.seen")
            .fetch_one(&mut admin)
            .await?;
    admin.close().await?;
    let expected = i64::try_from(sessions)? * i64::from(calls);
    let detail = format!(
        "{sessions} sessions × {calls} calls: {count} rows, max {max}, duplicate reads {duplicates}"
    );
    Ok(if duplicates == 0 && count == expected && max == expected {
        Verdict::Pass(detail)
    } else {
        Verdict::Fail(detail)
    })
}
