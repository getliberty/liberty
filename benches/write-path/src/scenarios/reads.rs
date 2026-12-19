//! Read workloads per layout (the storage-layout half of the decision):
//! RW1 document by id, RW2 the Studio document list, RW3 a reference
//! filter ordered by date with and without `documents_ref_pub`, and RW6 a
//! residual filter: SQL on `(body::jsonb)` per row, SQL on the shadow
//! `idx` (L-text-shadow), and streaming the bodies into the GROQ
//! evaluator. Every variant of a workload must return the same rows in the
//! same order (compared in full, not counted), and each query's plan must
//! use the index it is meant to use; either failing fails the benchmark.
//! With `--certify`, each layout runs on a quiet machine or is run again.

mod plan;
mod rw;
mod rw6;

use anyhow::{Result, bail};

use super::env::{Ctx, Env};
use crate::cli::{DocIdsIndex, WritePath};
use crate::layout::Layout;
use crate::report::out;
use crate::server::{BenchServer, Phase, QuietRun, Verdict, require_quiet};
use crate::setup::SchemaSpec;

/// Reads.
pub(crate) async fn reads(ctx: &Ctx) -> Result<()> {
    out("\n## Read workloads RW1-RW3, RW6 by layout\n");
    let quiet = BenchServer::load()?.quiet;
    for layout in Layout::ALL {
        let spec = SchemaSpec {
            layout,
            path: WritePath::DStar,
            doc_ids_index: DocIdsIndex::Gin,
            datasets: 1,
        };
        let mut attempts = 0;
        loop {
            attempts += 1;
            if attempts > 2 {
                bail!("reads on {layout:?}: no quiet run in two attempts");
            }
            if ctx.args.certify {
                require_quiet(&quiet, Phase::Before).await?;
            }
            let env = Env::prepare(ctx, spec).await?;
            let gate = ctx.args.certify.then(QuietRun::start);
            let result = per_layout(ctx, &env, layout).await;
            env.finish(ctx).await?;
            result?;
            let Some(gate) = gate else { break };
            let (verdict, seen) = gate.finish(&quiet).await?;
            out(&format!("quiet gate: {seen}"));
            match verdict {
                Verdict::Quiet => break,
                Verdict::Busy(why) => out(&format!("DISCARDED reads on {layout:?}: {why}")),
            }
        }
    }
    Ok(())
}

async fn per_layout(ctx: &Ctx, env: &Env, layout: Layout) -> Result<()> {
    let mut conn = env.db.connect("bench-reads").await?;
    out(&format!(
        "\n### {layout:?}\n\n{}",
        crate::measure::Summary::HEADER
    ));
    rw::rw1(ctx, env, &mut conn).await?;
    rw::rw2(ctx, env, &mut conn).await?;
    rw::rw3(ctx, env, &mut conn, layout).await?;
    rw6::rw6(ctx, env, &mut conn, layout).await?;
    sqlx::Connection::close(conn).await?;
    Ok(())
}
