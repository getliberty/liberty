//! B7 (WPD §7.3): WAL per commit, by layout, `txn_index.doc_ids` index
//! (GIN / side table / none), queue overhead (enqueue on/off),
//! `wal_compression` (lz4/off) and index set (full / PK + Studio list
//! only). One writer, sequential commits, each variant after a CHECKPOINT
//! so every variant starts with the same full-page-image state. The
//! numbers are WAL records, bytes and FPIs of the bench's own backends:
//! deterministic for a given seed, valid on a busy machine. Fallback A is
//! measured too (one node, sequential commits: its `commit_batch` with the
//! second `documents.seq` update, and its NOTIFY), under the default
//! variant; its lease renewals (one small update a second) are included.

use std::sync::Arc;

use anyhow::Result;
use sqlx::{Connection, Executor};

use super::env::{Ctx, Env};
use crate::cli::{DocIdsIndex, WritePath};
use crate::layout::Layout;
use crate::load::Workload;
use crate::measure::{Counters, IDLE_FLUSH, Probe, flush_now};
use crate::path::{Cluster, ClusterSpec, CommitOutcome, DStarWriter, Sequencing};
use crate::report::{out, progress};
use crate::setup::SchemaSpec;

/// Which secondary indexes `documents` keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IndexSet {
    /// Every index of `install_layout`.
    Full,
    /// The primary key and the Studio list index only.
    Minimal,
}

/// The indexes `Minimal` drops (named in `sql/candidate_schema.sql`).
const OPTIONAL_INDEXES: [&str; 4] = [
    "documents_family",
    "documents_ref_pub",
    "documents_slug",
    "documents_title_tsv",
];

#[derive(Debug, Clone, Copy)]
struct Variant {
    doc_ids: DocIdsIndex,
    enqueue: bool,
    compression: bool,
    indexes: IndexSet,
}

fn variants() -> Vec<Variant> {
    let mut all = Vec::new();
    for doc_ids in [DocIdsIndex::Gin, DocIdsIndex::Side, DocIdsIndex::None] {
        for enqueue in [true, false] {
            for compression in [true, false] {
                all.push(Variant {
                    doc_ids,
                    enqueue,
                    compression,
                    indexes: IndexSet::Full,
                });
            }
        }
    }
    // Last: dropping indexes cannot be undone within one database.
    all.push(Variant {
        doc_ids: DocIdsIndex::Gin,
        enqueue: true,
        compression: true,
        indexes: IndexSet::Minimal,
    });
    all
}

/// B7.
pub(crate) async fn b7(ctx: &Ctx) -> Result<()> {
    out("\n## B7: WAL per commit\n");
    let n = if ctx.args.smoke { 100 } else { 2_000 };
    out(&format!(
        "{n} sequential single-document commits per variant, after a CHECKPOINT.\n"
    ));
    out(
        "| layout | doc_ids (or path) | enqueue | wal_compression | indexes | WAL B/commit | records/commit | FPI/commit | HOT % |\n|---|---|---|---|---|---:|---:|---:|---:|",
    );
    for layout in Layout::ALL {
        let spec = SchemaSpec {
            layout,
            path: WritePath::DStar,
            doc_ids_index: DocIdsIndex::Gin,
            datasets: 1,
        };
        let env = Env::prepare(ctx, spec).await?;
        let result = per_layout(ctx, &env, layout, n).await;
        env.finish(ctx).await?;
        result?;
        let spec = SchemaSpec {
            path: WritePath::SingleWriter,
            ..spec
        };
        let env = Env::prepare(ctx, spec).await?;
        let result = single_writer(ctx, &env, layout, n).await;
        env.finish(ctx).await?;
        result?;
    }
    Ok(())
}

/// A's WAL per commit: one node, `n` sequential commits (batches of one).
/// Its backends are read while alive, each time after `IDLE_FLUSH`.
async fn single_writer(ctx: &Ctx, env: &Env, layout: Layout, n: u64) -> Result<()> {
    let workload = Workload::new(env.datasets.clone(), ctx.args.docs, None, 0.0);
    let spec = ClusterSpec {
        path: WritePath::SingleWriter,
        nodes: 1,
        writers: 1,
        layout,
        datasets: env.datasets.clone(),
        sequencer: false,
        sequencing: Sequencing::Leased,
        enqueue: false,
        tailers: false,
    };
    let mut admin = env.db.connect("bench-b7-admin").await?;
    admin.execute("CHECKPOINT").await?;
    let cluster = Cluster::start(&env.db, &spec, Arc::new(Probe::new(1)?)).await?;
    tokio::time::sleep(IDLE_FLUSH).await;
    let before = Counters::read(&mut admin, env.db.backends()).await?;
    for i in 0..n {
        let req = workload.request(i)?;
        let outcome = cluster.write(0, &req).await?;
        if !matches!(outcome, CommitOutcome::Committed { .. }) {
            anyhow::bail!("B7 (A) write {} answered {}", req.txn, outcome.label());
        }
        workload.acked(&req, &outcome)?;
    }
    tokio::time::sleep(IDLE_FLUSH).await;
    let d = Counters::read(&mut admin, env.db.backends())
        .await?
        .since(&before);
    cluster.shutdown().await?;
    admin.close().await?;
    row(layout, "A (single writer)", "-", "lz4", "Full", &d, n);
    Ok(())
}

/// One table row of per-commit WAL.
fn row(
    layout: Layout,
    doc_ids: &str,
    enqueue: &str,
    compression: &str,
    indexes: &str,
    d: &Counters,
    n: u64,
) {
    let per = |x: f64| x / n as f64;
    let hot = if d.tup_updated > 0 {
        100.0 * d.tup_hot_updated as f64 / d.tup_updated as f64
    } else {
        0.0
    };
    out(&format!(
        "| {layout:?} | {doc_ids} | {enqueue} | {compression} | {indexes} | {:.0} | {:.1} | {:.3} | {hot:.0} |",
        per(d.wal_bytes),
        per(d.wal_records),
        per(d.wal_fpi)
    ));
}

async fn per_layout(ctx: &Ctx, env: &Env, layout: Layout, n: u64) -> Result<()> {
    let workload = Workload::new(env.datasets.clone(), ctx.args.docs, None, 0.0);
    let mut admin = env.db.connect("bench-b7-admin").await?;
    let mut sent = 0;
    for v in variants() {
        progress(&format!("B7 {layout:?} {v:?}"));
        sqlx::query("SELECT liberty_write.set_doc_ids_index($1)")
            .bind(v.doc_ids.sql_name())
            .execute(&mut admin)
            .await?;
        let compression = if v.compression { "lz4" } else { "off" };
        admin
            .execute(sqlx::AssertSqlSafe(format!(
                "ALTER DATABASE \"{}\" SET wal_compression = {compression}",
                env.db.name()
            )))
            .await?;
        if v.indexes == IndexSet::Minimal {
            for index in OPTIONAL_INDEXES {
                admin
                    .execute(sqlx::AssertSqlSafe(format!("DROP INDEX {index}")))
                    .await?;
            }
        }
        sqlx::query("SELECT liberty_write.set_enqueue($1)")
            .bind(v.enqueue)
            .execute(&mut admin)
            .await?;
        admin.execute("CHECKPOINT").await?;
        // A fresh pool: database settings apply to new connections.
        let writer = DStarWriter {
            pool: env.db.pool(1, "bench-b7-writer").await?,
            layout,
            probe: Arc::new(Probe::new(1)?),
            skew: time::Duration::ZERO,
        };
        flush_now(&writer.pool).await?;
        let before = Counters::read(&mut admin, env.db.backends()).await?;
        for _ in 0..n {
            let req = workload.request(sent)?;
            sent += 1;
            let outcome = writer.write(&req).await?;
            if !matches!(outcome, CommitOutcome::Committed { .. }) {
                anyhow::bail!("B7 write {} answered {}", req.txn, outcome.label());
            }
            workload.acked(&req, &outcome)?;
        }
        // Read while the writer's backend is alive, after it flushed.
        flush_now(&writer.pool).await?;
        let d = Counters::read(&mut admin, env.db.backends())
            .await?
            .since(&before);
        writer.pool.close().await;
        row(
            layout,
            &format!("{:?}", v.doc_ids),
            &v.enqueue.to_string(),
            compression,
            &format!("{:?}", v.indexes),
            &d,
            n,
        );
    }
    admin.close().await?;
    Ok(())
}
