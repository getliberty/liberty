//! The query part of the report: every phase measured and its plans.

use std::sync::Arc;

use anyhow::Result;
use sqlx::{AssertSqlSafe, PgPool};

use super::bench::bench;
use super::sql::{ExplainArgs, Q2_INDEX, Q5_INDEX, Query, explain_target};
use crate::generate::{DATASET, Layout, PROJECT};
use crate::setup::exec;
use crate::stats::Summary;
use crate::{Args, out};
use storage_spike::progress;

/// The plan of `q` (`EXPLAIN ANALYZE`), its heaviest parameters bound.
async fn explain(pool: &PgPool, layout: &Layout, q: Query) -> Result<Vec<String>> {
    let (sql, args) = explain_target(q, layout);
    let text = format!("EXPLAIN (ANALYZE, BUFFERS, COSTS OFF) {sql}");
    let mut query = sqlx::query_scalar::<_, String>(AssertSqlSafe(text))
        .bind(PROJECT)
        .bind(DATASET);
    match args {
        ExplainArgs::None => {}
        ExplainArgs::Text(p) => query = query.bind(p),
        ExplainArgs::List => query = query.bind("article").bind(0i64),
    }
    Ok(query.fetch_all(pool).await?)
}

/// The query phases: each query single and concurrent, then its plan;
/// the indexes of a phase are built before it.
pub(crate) async fn run_queries(pool: &PgPool, layout: &Arc<Layout>, a: &Args) -> Result<()> {
    // A query filter re-measures in the current index state (no drop/rebuild).
    let picked =
        |q: Query| a.queries.is_empty() || a.queries.iter().any(|s| *s == format!("{q:?}"));
    if a.queries.is_empty() {
        exec(pool, "DROP INDEX IF EXISTS documents_cat_pub_idx").await?;
        exec(pool, "DROP INDEX IF EXISTS documents_seo_priority_idx").await?;
    }
    exec(pool, "VACUUM (ANALYZE) documents").await?;
    let phases: [(&[Query], Option<&str>); 3] = [
        (
            &[
                Query::Q1,
                Query::Q1b,
                Query::Q2,
                Query::Q3,
                Query::Q4,
                Query::Q5,
                Query::Q6,
            ],
            None,
        ),
        (
            &[Query::Q2x, Query::Q2bLimit, Query::Q2bAll],
            Some(Q2_INDEX),
        ),
        (&[Query::Q5x], Some(Q5_INDEX)),
    ];
    let mut rows = Vec::new();
    let mut plans = Vec::new();
    for (qs, index) in phases {
        if let Some(sql) = index {
            let t = std::time::Instant::now();
            exec(pool, sql).await?;
            exec(pool, "ANALYZE documents").await?;
            rows.push(format!(
                "<!-- built index in {:.1} s: {} -->",
                t.elapsed().as_secs_f64(),
                sql.replace('\n', " ")
            ));
        }
        for &q in qs.iter().filter(|&&q| picked(q)) {
            let slow = matches!(q, Query::Q5 | Query::Q2bAll);
            let (runs, conc_runs) = if slow {
                (a.slow_runs, (a.slow_runs / 10).max(3))
            } else {
                (a.runs, a.conc_runs)
            };
            let warm = if slow { 3 } else { 100 };
            progress(&format!("{}: single x{runs}", q.label()));
            let s = bench(pool, layout, q, 1, runs, warm, a.vary).await?;
            rows.push(s.row());
            progress(&format!("{}: {} conc x{conc_runs}", q.label(), a.conc));
            let c = bench(pool, layout, q, a.conc, conc_runs, warm.min(10), a.vary).await?;
            rows.push(c.row());
            plans.push(format!(
                "### {}\n\n```\n{}\n```\n",
                q.label(),
                explain(pool, layout, q).await?.join("\n")
            ));
        }
    }
    out("\n## Queries\n");
    out(Summary::header());
    for r in rows {
        out(&r);
    }
    out("\n## Plans (EXPLAIN ANALYZE, heaviest category for Q2)\n");
    for p in plans {
        out(&p);
    }
    Ok(())
}
