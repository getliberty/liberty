//! RW6: a residual filter no index serves, three ways: SQL on
//! `(body::jsonb)` per row, SQL on the shadow `idx` (L-text-shadow), and
//! streaming every article body into the GROQ evaluator. All three must
//! return exactly the same documents (the full id lists are compared).

use std::time::Instant;

use anyhow::{Result, anyhow, bail};
use futures_util::TryStreamExt;
use sqlx::PgConnection;

use super::plan::Query;
use crate::layout::Layout;
use crate::measure::Latency;
use crate::report::out;
use crate::scenarios::env::{Ctx, Env};

/// RW6's filter, in GROQ (the evaluator) and as a SQL residual over `doc`.
const RW6_GROQ: &str = r#"*[_type == "article" && rating > 3]"#;

fn rw6_sql(doc: &str) -> String {
    format!(
        "SELECT id, body::text FROM documents WHERE dataset_id = $1 AND type = 'article' AND ({doc} ->> 'rating')::numeric > 3 ORDER BY id"
    )
}

/// RW6 on `layout`.
pub(crate) async fn rw6(
    ctx: &Ctx,
    env: &Env,
    conn: &mut PgConnection,
    layout: Layout,
) -> Result<()> {
    let ds = env.datasets[0];
    let n = if ctx.args.smoke { 5 } else { 50 };
    let mut variants: Vec<(&str, Vec<String>)> = Vec::new();
    let sql = |doc: &str| Query {
        sql: rw6_sql(doc),
        ds,
        arg: None,
    };
    let (h, ids) = sql(Layout::LJson.doc_expr()).timed(conn, n).await?;
    out(&h.summary("RW6 SQL residual on (body::jsonb)").row());
    variants.push(("SQL on (body::jsonb)", ids));
    if layout.has_shadow() {
        let (h, ids) = sql(layout.doc_expr()).timed(conn, n).await?;
        out(&h.summary("RW6 SQL residual on idx").row());
        variants.push(("SQL on idx", ids));
    }
    let (h, ids) = evaluated(conn, ds, n).await?;
    out(&h.summary("RW6 stream bodies + GROQ evaluator").row());
    variants.push(("GROQ evaluator", ids));
    let (first_name, first) = &variants[0];
    if first.is_empty() {
        bail!("RW6: no document matches the filter");
    }
    for (name, ids) in &variants[1..] {
        if ids != first {
            bail!(
                "RW6: {name} ({} ids) and {first_name} ({} ids) return different documents",
                ids.len(),
                first.len()
            );
        }
    }
    out(&format!(
        "RW6 parity: {} documents, the same set from every variant",
        first.len()
    ));
    Ok(())
}

/// RW6 by streaming every article body into the GROQ evaluator; the
/// matching ids, sorted.
async fn evaluated(conn: &mut PgConnection, ds: i32, n: u64) -> Result<(Latency, Vec<String>)> {
    let query = liberty_groq::parse(RW6_GROQ)?;
    let now =
        liberty_groq::DateTime::from_millis(0).ok_or_else(|| anyhow!("epoch out of range"))?;
    let context = liberty_groq::EvalContext::new(now);
    let mut h = Latency::new()?;
    let mut ids = Vec::new();
    for _ in 0..n {
        let started = Instant::now();
        let mut docs = Vec::new();
        let mut rows = sqlx::query_scalar::<_, String>(
            "SELECT body::text FROM documents WHERE dataset_id = $1 AND type = 'article'",
        )
        .bind(ds)
        .fetch(&mut *conn);
        while let Some(body) = rows.try_next().await? {
            docs.push(liberty_groq::Value::from(serde_json::from_str::<
                serde_json::Value,
            >(&body)?));
        }
        drop(rows);
        let result =
            liberty_groq::evaluate(&query, &liberty_groq::MemorySource::new(docs), &context)?;
        h.record(started.elapsed());
        let matched = result
            .as_array()
            .ok_or_else(|| anyhow!("RW6: the filter returned {result:?}"))?;
        ids = matched
            .iter()
            .map(|doc| {
                doc.as_object()
                    .and_then(|o| o.get("_id"))
                    .and_then(|id| id.as_str())
                    .map(str::to_owned)
                    .ok_or_else(|| anyhow!("RW6: a result without _id"))
            })
            .collect::<Result<Vec<_>>>()?;
        ids.sort_unstable();
    }
    Ok((h, ids))
}
