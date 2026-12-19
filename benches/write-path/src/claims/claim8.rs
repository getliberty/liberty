//! Claim 8 (WPD §13): a query cancel does not interrupt a backend blocked
//! in a send (`ProcessClientWriteInterrupt` acts only on `ProcDiePending`).
//!
//! The experiment avoids what made the first probe unsound (a single
//! wait-event sample, through a port proxy that may drain the socket):
//! - the client is `psql` on the bench server's Unix socket (inside the
//!   container, or on the host for the native cluster), streaming `COPY … TO STDOUT` into a pipe nobody reads, so
//!   the send blocks for real and nothing drains it;
//! - every row the statement produces advances a sequence
//!   (`liberty_bench_probe.claim8_progress`, non-transactional), so
//!   progress is seen directly, not inferred from a wait event;
//! - 10 Hz samples over a 3 s control window (no cancel), then over 3 s
//!   after the cancel.
//!
//! Pass: the control is frozen (no progress, always `Client:ClientWrite`)
//! and stays so after the cancel, with the statement's lock still held.
//! Fail: the control is frozen but the cancel ends the statement or makes
//! it progress. Inconclusive (not run): the control was not frozen.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use sqlx::{Connection, PgConnection};

use crate::report::Verdict;
use crate::server::Platform;
use crate::setup::BenchDb;

/// The advisory lock the statement holds while it streams.
const KEY: i64 = 8_008;
/// The client's application name, to find its backend.
const APP: &str = "bench-claim8";
const PERIOD: Duration = Duration::from_millis(100);
const WINDOW: usize = 30;

/// One 10 Hz sample of the streaming backend.
#[derive(Debug, Clone, PartialEq)]
struct Sample {
    wait: Option<String>,
    progress: i64,
}

/// Samples `pid` `WINDOW` times at 10 Hz.
async fn window(probe: &mut PgConnection, pid: i32) -> Result<Vec<Sample>> {
    let mut out = Vec::with_capacity(WINDOW);
    let mut tick = tokio::time::interval(PERIOD);
    for _ in 0..WINDOW {
        tick.tick().await;
        let (wait, progress): (Option<String>, i64) = sqlx::query_as(
            "SELECT (SELECT wait_event_type || ':' || wait_event FROM pg_stat_activity WHERE pid = $1),
                    (SELECT last_value FROM liberty_bench_probe.claim8_progress)",
        )
        .bind(pid)
        .fetch_one(&mut *probe)
        .await?;
        out.push(Sample { wait, progress });
    }
    Ok(out)
}

/// Frozen: every sample blocked in the send, no row produced.
fn frozen(samples: &[Sample]) -> bool {
    let first = samples.first().map(|s| s.progress);
    samples
        .iter()
        .all(|s| s.wait.as_deref() == Some("Client:ClientWrite") && Some(s.progress) == first)
}

fn describe(samples: &[Sample]) -> String {
    let (first, last) = (samples.first(), samples.last());
    let blocked = samples
        .iter()
        .filter(|s| s.wait.as_deref() == Some("Client:ClientWrite"))
        .count();
    format!(
        "{blocked}/{} samples in ClientWrite, progress {:?} → {:?}",
        samples.len(),
        first.map(|s| s.progress),
        last.map(|s| s.progress)
    )
}

/// Runs the experiment on `db`, a database of the bench server.
pub(crate) async fn cancel_while_blocked(platform: &Platform, db: &BenchDb) -> Result<Verdict> {
    let sql = format!(
        "COPY (SELECT nextval('liberty_bench_probe.claim8_progress'), repeat('x', 1000)
                 FROM (SELECT pg_advisory_xact_lock({KEY})) l, generate_series(1, 5000000)) TO STDOUT"
    );
    // `sleep` never reads the pipe; when it exits, psql gets SIGPIPE.
    let mut cmd = platform.psql_into_stalled_pipe(APP, db.name(), &sql);
    cmd.kill_on_drop(true);
    let mut client = cmd
        .spawn()
        .map_err(|e| anyhow!("starting psql on the bench server: {e}"))?;
    let mut probe = db.connect("bench-claim8-probe").await?;
    let result = observe(&mut probe).await;
    let cleanup: Result<bool, sqlx::Error> = sqlx::query_scalar(
        "SELECT coalesce(bool_or(pg_terminate_backend(pid)), false) FROM pg_stat_activity WHERE application_name = $1",
    )
    .bind(APP)
    .fetch_one(&mut probe)
    .await;
    client.kill().await?;
    probe.close().await?;
    cleanup?;
    result
}

async fn observe(probe: &mut PgConnection) -> Result<Verdict> {
    let mut pid = None;
    for _ in 0..50 {
        pid = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity WHERE application_name = $1 AND state = 'active'",
        )
        .bind(APP)
        .fetch_optional(&mut *probe)
        .await?;
        if pid.is_some() {
            break;
        }
        tokio::time::sleep(PERIOD).await;
    }
    let Some(pid) = pid else {
        bail!("claim 8: psql's backend never started")
    };
    // Let the pipe and the socket buffers fill.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let control = window(probe, pid).await?;
    let cancelled: bool = sqlx::query_scalar("SELECT pg_cancel_backend($1)")
        .bind(pid)
        .fetch_one(&mut *probe)
        .await?;
    let after = window(probe, pid).await?;
    let lock_free: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(KEY)
        .fetch_one(&mut *probe)
        .await?;
    let text = format!(
        "Unix socket, 10 Hz: control {}; cancel sent = {cancelled}; after it {}; lock free after = {lock_free}",
        describe(&control),
        describe(&after)
    );
    Ok(if !frozen(&control) {
        Verdict::NotRun(format!("inconclusive: the control was not frozen; {text}"))
    } else if frozen(&after) && !lock_free {
        Verdict::Pass(text)
    } else {
        Verdict::Fail(text)
    })
}

#[cfg(test)]
mod tests {
    use super::{Sample, frozen};

    fn s(wait: &str, progress: i64) -> Sample {
        Sample {
            wait: Some(wait.to_owned()),
            progress,
        }
    }

    #[test]
    fn frozen_needs_every_sample_blocked_without_progress() {
        assert!(frozen(&[
            s("Client:ClientWrite", 7),
            s("Client:ClientWrite", 7)
        ]));
        assert!(!frozen(&[
            s("Client:ClientWrite", 7),
            s("Client:ClientWrite", 9)
        ]));
        assert!(!frozen(&[
            s("Client:ClientWrite", 7),
            s("IO:DataFileRead", 7)
        ]));
    }
}
