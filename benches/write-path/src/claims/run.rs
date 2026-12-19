//! Runs every claim check on one small database with the probes of
//! `sql/claim_probes.sql`.

use anyhow::{Context, Result, bail};

use super::{claim8, send, server, snapshot};
use crate::cli::{DocIdsIndex, WritePath};
use crate::report::{Verdict, out, verdict_table};
use crate::scenarios::{Ctx, Env};
use crate::setup::SchemaSpec;

const PROBES: &str = include_str!("../../sql/claim_probes.sql");

/// `claims`.
pub(crate) async fn claims(ctx: &Ctx) -> Result<()> {
    out("\n## WPD §13 claims\n");
    let mut small = ctx.clone();
    small.args.docs = 100;
    let spec = SchemaSpec {
        layout: ctx.args.layout,
        path: WritePath::DStar,
        doc_ids_index: DocIdsIndex::Gin,
        datasets: 1,
    };
    let env = Env::prepare(&small, spec).await?;
    let result = run(ctx, &env).await;
    env.finish(ctx).await?;
    if result? > 0 {
        bail!("a §13 claim did not hold on this server");
    }
    Ok(())
}

async fn run(ctx: &Ctx, env: &Env) -> Result<usize> {
    let pool = env.db.pool(1, "bench-claim-probes").await?;
    sqlx::raw_sql(PROBES)
        .execute(&pool)
        .await
        .context("sql/claim_probes.sql")?;
    pool.close().await;
    let db = &env.db;
    let (calls, n) = if ctx.args.smoke {
        (100, 100)
    } else {
        (2_000, 2_000)
    };
    let flush = send::locks_and_sends(db).await?;
    let cancel = match &ctx.platform {
        Some(platform) => claim8::cancel_while_blocked(platform, db).await?,
        None => Verdict::NotRun(
            "needs a dedicated bench server (a client on its Unix socket); the first probe, through a port proxy, was unsound".to_owned(),
        ),
    };
    let verdicts = [
        (
            "1. locks are released after the commit is visible",
            snapshot::visible_before_release(db, 4, calls).await?,
        ),
        (
            "2. pg_current_wal_insert_lsn() for non-superusers",
            server::insert_lsn_privilege(db).await?,
        ),
        (
            "3. fresh snapshot per statement in a VOLATILE function",
            snapshot::fresh_snapshot(db).await?,
        ),
        (
            "4. autocommit releases locks before flushing a (small) result",
            flush,
        ),
        (
            "5. a notify-only transaction does not flush WAL",
            server::notify_without_flush(db, n).await?,
        ),
        (
            "6. no HOT when an expression index's column changes",
            server::no_hot_with_expression_index(db).await?,
        ),
        (
            "7. fsync_writethrough issues F_FULLFSYNC (macOS)",
            server::fsync_writethrough(db).await?,
        ),
        (
            "8. a cancel does not interrupt a backend blocked in a send",
            cancel,
        ),
    ];
    Ok(verdict_table("claim", &verdicts))
}
