//! B5's mid-cycle probe: a sequencer backend killed while its cycle has
//! stamped but not committed.

use std::time::Duration;

use anyhow::Result;
use sqlx::{Connection, Executor};

use super::request;
use crate::path::DStarWriter;
use crate::report::Verdict;

/// A sequencer cycle running inside an open transaction (it has stamped,
/// not committed) is terminated while a second cycle waits on its lock:
/// the first rolls back, the second stamps every pending row exactly once.
pub(super) async fn mid_cycle(
    db: &crate::setup::BenchDb,
    writer: &DStarWriter,
    ds: i32,
) -> Result<Verdict> {
    for n in 0..5 {
        writer
            .write(&request(ds, &[(10 + n, None)], false, 10 + n)?)
            .await?;
    }
    let mut victim = db.connect("bench-fault-victim").await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut victim)
        .await?;
    victim.execute("BEGIN").await?;
    let (_, stamped_in_victim): (i64, i64) =
        sqlx::query_as("SELECT hi, stamped FROM liberty_write.sequence($1, 5000)")
            .bind(ds)
            .fetch_one(&mut victim)
            .await?;
    let mut waiter = db.connect("bench-fault-waiter").await?;
    let wait = tokio::spawn(async move {
        let row: (i64, i64) =
            sqlx::query_as("SELECT hi, stamped FROM liberty_write.sequence($1, 5000)")
                .bind(ds)
                .fetch_one(&mut waiter)
                .await?;
        waiter.close().await?;
        anyhow::Ok(row)
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut admin = db.connect("bench-fault-admin").await?;
    let killed: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(&mut admin)
        .await?;
    let (_, stamped_by_waiter) = wait.await??;
    let (count, lo, hi, pending): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), min(seq), max(seq), (SELECT count(*) FROM txn_pending WHERE dataset_id = $1)
           FROM txn_seq WHERE dataset_id = $1",
    )
    .bind(ds)
    .fetch_one(&mut admin)
    .await?;
    admin.close().await?;
    let dense = hi - lo + 1 == count && lo == 1;
    Ok(
        if killed
            && stamped_in_victim >= 5
            && stamped_by_waiter == stamped_in_victim
            && dense
            && pending == 0
        {
            Verdict::Pass(format!(
                "victim had stamped {stamped_in_victim} uncommitted; after the kill the waiting cycle stamped {stamped_by_waiter}; seqs 1..{hi} dense"
            ))
        } else {
            Verdict::Fail(format!(
                "killed {killed}, victim {stamped_in_victim}, waiter {stamped_by_waiter}, dense {dense}, pending {pending}"
            ))
        },
    )
}
