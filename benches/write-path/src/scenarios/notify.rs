//! B6 (WPD §7.2): what a NOTIFY costs. Part 1 counts, per transaction, the
//! WAL fsyncs and bytes of one backend (PostgreSQL 18 per-backend I/O) for
//! notify-only, insert-only and notify + insert transactions: deterministic,
//! valid on a busy machine. Part 2 runs many concurrent notifiers and
//! samples their wait events (the notify queue's shared-object lock); its
//! rate is a timing, so with `--certify` it runs under the quiet gate and
//! a run on a busy machine fails (run it again).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use sqlx::postgres::PgListener;
use sqlx::{Connection, Executor, PgConnection};

use super::env::{Ctx, Env};
use super::pipeline::schema;
use crate::cli::WritePath;
use crate::measure::{Sampler, flush_now};
use crate::report::{out, progress};
use crate::server::{BenchServer, Phase, QuietRun, Verdict, require_quiet};
use crate::setup::BenchDb;

const CHANNEL: &str = "liberty_b6";

/// One backend's WAL counters (cumulative).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct BackendWal {
    pub(crate) fsyncs: f64,
    pub(crate) writes: f64,
    pub(crate) bytes: f64,
}

impl BackendWal {
    /// Reads `pid`'s counters through `observer` (another connection).
    pub(crate) async fn read(observer: &mut PgConnection, pid: i32) -> Result<Self> {
        let (fsyncs, writes, bytes): (f64, f64, f64) = sqlx::query_as(
            "SELECT coalesce((SELECT sum(fsyncs) FROM pg_stat_get_backend_io($1) WHERE object = 'wal'), 0)::float8,
                    coalesce((SELECT sum(writes) FROM pg_stat_get_backend_io($1) WHERE object = 'wal'), 0)::float8,
                    (SELECT wal_bytes FROM pg_stat_get_backend_wal($1))::float8",
        )
        .bind(pid)
        .fetch_one(observer)
        .await?;
        Ok(Self {
            fsyncs,
            writes,
            bytes,
        })
    }
}

/// The transaction shapes part 1 compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    NotifyOnly,
    InsertOnly,
    NotifyAndInsert,
}

impl Shape {
    fn sql(self) -> &'static str {
        match self {
            Self::NotifyOnly => "SELECT pg_notify('liberty_b6', 'x')",
            Self::InsertOnly => "INSERT INTO b6_scratch VALUES (1)",
            Self::NotifyAndInsert => {
                "WITH n AS (SELECT pg_notify('liberty_b6', 'x')) INSERT INTO b6_scratch SELECT 1 FROM n"
            }
        }
    }
}

/// Per-transaction WAL fsyncs, writes and bytes of `n` autocommit
/// transactions of `shape`, on one backend of `db`.
pub(crate) async fn per_transaction(db: &BenchDb, shape: Shape, n: u32) -> Result<BackendWal> {
    let mut worker = db.connect("bench-b6-worker").await?;
    let mut observer = db.connect("bench-b6-observer").await?;
    worker
        .execute("CREATE TABLE IF NOT EXISTS b6_scratch (n int)")
        .await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut worker)
        .await?;
    flush_now(&mut worker).await?;
    let before = BackendWal::read(&mut observer, pid).await?;
    for _ in 0..n {
        worker.execute(shape.sql()).await?;
    }
    flush_now(&mut worker).await?;
    let after = BackendWal::read(&mut observer, pid).await?;
    worker.close().await?;
    observer.close().await?;
    let per = f64::from(n);
    Ok(BackendWal {
        fsyncs: (after.fsyncs - before.fsyncs) / per,
        writes: (after.writes - before.writes) / per,
        bytes: (after.bytes - before.bytes) / per,
    })
}

/// B6.
pub(crate) async fn b6(ctx: &Ctx) -> Result<()> {
    out("\n## B6: notify cost\n");
    let mut small = ctx.clone();
    small.args.docs = 100;
    let env = Env::prepare(&small, schema(&small, WritePath::DStar, 1)).await?;
    let result = run(ctx, &env).await;
    env.finish(ctx).await?;
    result
}

async fn run(ctx: &Ctx, env: &Env) -> Result<()> {
    let n = if ctx.args.smoke { 100 } else { 2_000 };
    out(&format!(
        "Part 1: {n} autocommit transactions on one backend (deterministic)\n"
    ));
    out(
        "| transaction | WAL fsyncs / tx | WAL writes / tx | WAL bytes / tx |\n|---|---:|---:|---:|",
    );
    for shape in [Shape::NotifyOnly, Shape::InsertOnly, Shape::NotifyAndInsert] {
        let wal = per_transaction(&env.db, shape, n).await?;
        out(&format!(
            "| {shape:?} | {:.3} | {:.3} | {:.0} |",
            wal.fsyncs, wal.writes, wal.bytes
        ));
    }
    let notifiers = if ctx.args.smoke { 16 } else { 64 };
    let secs = ctx.args.duration().as_secs().min(30);
    out(&format!(
        "\nPart 2: {notifiers} concurrent notifiers for {secs} s, one listener draining\n"
    ));
    progress(&format!("B6 part 2: {notifiers} notifiers"));
    let quiet = BenchServer::load()?.quiet;
    if ctx.args.certify {
        require_quiet(&quiet, Phase::Before).await?;
    }
    let gate = ctx.args.certify.then(QuietRun::start);
    let mut listener =
        PgListener::connect_with(&env.db.pool(1, "bench-b6-listener").await?).await?;
    listener.listen(CHANNEL).await?;
    let heard = Arc::new(AtomicU64::new(0));
    let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
    let drain = {
        let heard = Arc::clone(&heard);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stopped => return anyhow::Ok(()),
                    message = listener.recv() => {
                        message?;
                        heard.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        })
    };
    let sampler = Sampler::start(env.db.connect("bench-sampler").await?, Instant::now());
    let deadline = Instant::now() + Duration::from_secs(secs);
    let sent = Arc::new(AtomicU64::new(0));
    let mut tasks = Vec::new();
    for _ in 0..notifiers {
        let mut conn = env.db.connect("bench-b6-notifier").await?;
        let sent = Arc::clone(&sent);
        tasks.push(tokio::spawn(async move {
            while Instant::now() < deadline {
                conn.execute(Shape::NotifyOnly.sql()).await?;
                sent.fetch_add(1, Ordering::Relaxed);
            }
            conn.close().await?;
            anyhow::Ok(())
        }));
    }
    for task in tasks {
        task.await??;
    }
    let samples = sampler.stop().await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    stop.send(())
        .map_err(|()| anyhow::anyhow!("the B6 listener ended early"))?;
    drain.await??;
    let total = sent.load(Ordering::Relaxed);
    out(&format!(
        "{total} notifications ({:.0}/s), {} heard by the listener",
        total as f64 / secs as f64,
        heard.load(Ordering::Relaxed)
    ));
    let mut waits: Vec<_> = samples.waits.iter().collect();
    waits.sort_by(|a, b| b.1.cmp(a.1));
    out(&format!("wait events (10 Hz samples): {waits:?}"));
    if let Some(gate) = gate {
        let (verdict, seen) = gate.finish(&quiet).await?;
        out(&format!("quiet gate: {seen}"));
        if let Verdict::Busy(why) = verdict {
            anyhow::bail!(
                "B6 part 2 ran on a busy machine ({why}): its rate is not valid; run B6 again"
            );
        }
    }
    Ok(())
}
