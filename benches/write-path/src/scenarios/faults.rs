//! B5: fault injection against D* (WPD §9, G8). Deterministic probes first,
//! each a typed verdict, then a load step that loses a node's sequencer
//! halfway and must still pass the parity check. Faults this host cannot
//! inject are reported as not run, with the reason (never as passed).

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde_json::json;
use sqlx::Connection;

mod cycle;
mod g8;

pub(crate) use g8::G8;

use super::env::{Ctx, Env};
use super::pipeline::schema;
use super::step::{Step, run_step};
use crate::cli::WritePath;
use crate::measure::Probe;
use crate::path::plan::{DocPatch, WriteRequest};
use crate::path::{Cluster, ClusterSpec, CommitOutcome, DStarWriter, Sequencing};
use crate::report::{Verdict, out, verdict_table};
use crate::setup::docgen::doc_id;

pub(super) fn request(
    ds: i32,
    docs: &[(u64, Option<String>)],
    family_lock: bool,
    n: u64,
) -> Result<WriteRequest> {
    let docs = docs
        .iter()
        .map(|(doc, rev)| {
            DocPatch::set(
                &doc_id(*doc),
                &json!({"title": format!("fault {n}")}),
                rev.clone(),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(WriteRequest {
        ds,
        txn: uuid::Uuid::now_v7().to_string(),
        docs,
        family_lock,
    })
}

/// B5 as a command: `Ok` only when G8 passed.
pub(crate) async fn b5(ctx: &Ctx) -> Result<()> {
    match g8(ctx).await {
        G8::Pass => Ok(()),
        G8::Fail(why) => bail!("B5: G8 failed: {why}"),
        G8::Undecided(why) => bail!("B5: G8 undecided (harness error or invalid run): {why}"),
    }
}

/// B5: the probes, then the load step with a node's sequencer killed.
pub(crate) async fn g8(ctx: &Ctx) -> G8 {
    match run_b5(ctx).await {
        Ok(verdict) => verdict,
        Err(error) => G8::Undecided(format!("{error:#}")),
    }
}

async fn run_b5(ctx: &Ctx) -> Result<G8> {
    out("\n## B5: fault injection (D*)\n");
    let env = Env::prepare(ctx, schema(ctx, WritePath::DStar, 1)).await?;
    let probed = probes(ctx, &env).await;
    let load = match &probed {
        Ok(0) => {
            let step = Step {
                kill_at_half: true,
                restart_at_half: ctx.restart.is_some(),
                ..Step::pipeline(
                    "B5: D* load, node 1's sequencer killed halfway",
                    ctx.args.rate,
                )
            };
            run_step(ctx, &env, &step).await
        }
        Ok(_) | Err(_) => Err(anyhow!(
            "the load step did not run (a probe failed or errored)"
        )),
    };
    env.finish(ctx).await?;
    Ok(G8::judge(probed?, &load))
}

async fn probes(ctx: &Ctx, env: &Env) -> Result<usize> {
    let ds = env.datasets[0];
    let probe = Arc::new(Probe::new(2)?);
    // Two nodes with sequencers (sweepers) for the "died before poke" probe.
    let spec = ClusterSpec {
        path: WritePath::DStar,
        nodes: 2,
        writers: 2,
        layout: env.spec.layout,
        datasets: env.datasets.clone(),
        sequencer: true,
        sequencing: Sequencing::Leased,
        enqueue: true,
        tailers: false,
    };
    let cluster = Cluster::start(&env.db, &spec, Arc::clone(&probe)).await?;
    let writer = cluster
        .dstar(0)
        .ok_or_else(|| anyhow!("D* cluster without a D* writer"))?
        .clone();
    let mut verdicts = Vec::new();
    verdicts.push((
        "node dies after commit, before ack (retry elsewhere)",
        died_before_ack(&cluster, &writer, &env.db, ds).await?,
    ));
    verdicts.push((
        "retry of a committed publish with ifPublishedRevisionId",
        retried_publish(&cluster, ds).await?,
    ));
    verdicts.push((
        "concurrent duplicate of one transaction id",
        duplicate(&cluster, ds).await?,
    ));
    verdicts.push((
        "API clock steps back 1 s (H3 clamp)",
        clock_step(&writer, &env.db, ds).await?,
    ));
    cluster.shutdown().await?;
    verdicts.push((
        "sequencer backend killed mid-cycle",
        cycle::mid_cycle(&env.db, &writer, ds).await?,
    ));
    verdicts.push((
        "network partition mid-cycle / mid-result-send",
        Verdict::NotRun("needs `iptables DROP` between client and server (a Linux host); not injectable through Docker Desktop".to_owned()),
    ));
    verdicts.push(("PostgreSQL restart under load", restart(ctx)));
    Ok(verdict_table("fault", &verdicts))
}

/// Commit on node 0 without its sequencer ever hearing of it (the node
/// "died" before the ack); the client retries on node 1. Expect
/// `transactionAlreadyExists`, and the other node's sweeper to stamp it
/// within 450 ms (+ one cycle).
async fn died_before_ack(
    cluster: &Cluster,
    writer: &DStarWriter,
    db: &crate::setup::BenchDb,
    ds: i32,
) -> Result<Verdict> {
    let req = request(ds, &[(1, None)], false, 1)?;
    let committed_at = Instant::now();
    if writer.write(&req).await? != (CommitOutcome::Committed { seq: None }) {
        return Ok(Verdict::Fail("the first attempt did not commit".to_owned()));
    }
    let retry = cluster.write(1, &req).await?;
    let mut conn = db.connect("bench-fault").await?;
    let stamped_after = loop {
        let seq: Option<i64> =
            sqlx::query_scalar("SELECT seq FROM txn_seq WHERE dataset_id = $1 AND txn_id = $2")
                .bind(ds)
                .bind(&req.txn)
                .fetch_optional(&mut conn)
                .await?;
        if seq.is_some() {
            break Some(committed_at.elapsed());
        }
        if committed_at.elapsed() > Duration::from_secs(3) {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    conn.close().await?;
    Ok(match (retry, stamped_after) {
        (CommitOutcome::AlreadyExists, Some(t)) => Verdict::Pass(format!(
            "retry answered transactionAlreadyExists; the sweeper stamped it after {} ms",
            t.as_millis()
        )),
        (other, t) => Verdict::Fail(format!(
            "retry answered {}; stamped after {t:?}",
            other.label()
        )),
    })
}

/// A "publish" (two documents, family locks, a precondition on one) whose
/// ack was lost is sent again: C2 must answer "exists", not a revision
/// mismatch.
async fn retried_publish(cluster: &Cluster, ds: i32) -> Result<Verdict> {
    let req = request(
        ds,
        &[
            (2, Some(crate::setup::docgen::SEED_TXN.to_owned())),
            (3, None),
        ],
        true,
        2,
    )?;
    let first = cluster.write(0, &req).await?;
    let again = cluster.write(1, &req).await?;
    Ok(match (&first, &again) {
        (CommitOutcome::Committed { .. }, CommitOutcome::AlreadyExists) => {
            Verdict::Pass("committed, then transactionAlreadyExists".to_owned())
        }
        _ => Verdict::Fail(format!("{} then {}", first.label(), again.label())),
    })
}

/// The same transaction sent twice at once through two nodes: exactly one
/// commits, the other answers "exists".
async fn duplicate(cluster: &Cluster, ds: i32) -> Result<Verdict> {
    let req = request(ds, &[(4, None)], false, 3)?;
    let (a, b) = tokio::join!(cluster.write(0, &req), cluster.write(1, &req));
    let (a, b) = (a?, b?);
    let committed = [&a, &b]
        .iter()
        .filter(|o| matches!(o, CommitOutcome::Committed { .. }))
        .count();
    let exists = [&a, &b]
        .iter()
        .filter(|o| matches!(o, CommitOutcome::AlreadyExists))
        .count();
    Ok(if committed == 1 && exists == 1 {
        Verdict::Pass("one committed, one transactionAlreadyExists".to_owned())
    } else {
        Verdict::Fail(format!("{} and {}", a.label(), b.label()))
    })
}

/// A node whose clock is 1 s behind writes after a normal one: the
/// document's `updated_at` still increases (H3), by ≥ 1 µs.
async fn clock_step(writer: &DStarWriter, db: &crate::setup::BenchDb, ds: i32) -> Result<Verdict> {
    let behind = DStarWriter {
        skew: time::Duration::seconds(-1),
        ..writer.clone()
    };
    let read =
        async |conn: &mut sqlx::PgConnection| -> Result<time::OffsetDateTime> {
            Ok(sqlx::query_scalar(
                "SELECT updated_at FROM documents WHERE dataset_id = $1 AND id = $2",
            )
            .bind(ds)
            .bind(doc_id(5))
            .fetch_one(conn)
            .await?)
        };
    let mut conn = db.connect("bench-fault").await?;
    writer.write(&request(ds, &[(5, None)], false, 4)?).await?;
    let first = read(&mut conn).await?;
    behind.write(&request(ds, &[(5, None)], false, 5)?).await?;
    let second = read(&mut conn).await?;
    conn.close().await?;
    Ok(if second > first {
        Verdict::Pass(format!("updated_at {first} → {second}"))
    } else {
        Verdict::Fail(format!("updated_at went {first} → {second}"))
    })
}

/// A server restart under load needs a server the bench may restart; it
/// runs halfway through the load step (whose validity and parity decide).
fn restart(ctx: &Ctx) -> Verdict {
    match &ctx.restart {
        Some(how) => Verdict::NotRun(format!(
            "scheduled ({}): runs halfway through the load step below; its validity and parity decide",
            how.describe()
        )),
        None => Verdict::NotRun(
            "no way to restart this server (the shared dev server is never restarted; a dedicated bench server restarts itself, or pass --restart-cmd)".to_owned(),
        ),
    }
}
