//! RW1 (document by id), RW2 (the Studio list) and RW3 (a reference filter
//! ordered by date, with and without `documents_ref_pub`).

use anyhow::{Result, bail};
use sqlx::PgConnection;

use super::plan::Query;
use crate::layout::Layout;
use crate::measure::Latency;
use crate::report::out;
use crate::scenarios::env::{Ctx, Env};
use crate::setup::docgen::{TYPES, category_id, doc_id};

fn runs(ctx: &Ctx) -> u64 {
    if ctx.args.smoke { 30 } else { 1_000 }
}

/// RW1: one document by id, `runs` different ids; every one must exist.
pub(crate) async fn rw1(ctx: &Ctx, env: &Env, conn: &mut PgConnection) -> Result<()> {
    let ds = env.datasets[0];
    let sql = "SELECT id, body::text FROM documents WHERE dataset_id = $1 AND id = $2";
    let mut h = Latency::new()?;
    for i in 0..runs(ctx) {
        let id = doc_id(i * 7919 % ctx.args.docs);
        let query = Query {
            sql: sql.to_owned(),
            ds,
            arg: Some(id.clone()),
        };
        let ids = query.once(conn, &mut h).await?;
        if ids != [id.clone()] {
            bail!("RW1: document {id} returned {ids:?}");
        }
    }
    out(&h.summary("RW1 document by id").row());
    Query {
        sql: sql.to_owned(),
        ds,
        arg: Some(doc_id(1)),
    }
    .require_index(conn, "RW1", "documents_pkey")
    .await
}

/// RW2: the Studio list (type, newest first, 50).
pub(crate) async fn rw2(ctx: &Ctx, env: &Env, conn: &mut PgConnection) -> Result<()> {
    let ds = env.datasets[0];
    let sql = "SELECT id, body::text FROM documents WHERE dataset_id = $1 AND type = $2 ORDER BY updated_at DESC, id LIMIT 50";
    let mut h = Latency::new()?;
    for i in 0..runs(ctx) {
        let query = Query {
            sql: sql.to_owned(),
            ds,
            arg: Some(TYPES[usize::try_from(i)? % TYPES.len()].to_owned()),
        };
        let ids = query.once(conn, &mut h).await?;
        if ids.len() != 50.min(usize::try_from(ctx.args.docs / 10)?) {
            bail!("RW2: {} rows for a 50-row list", ids.len());
        }
    }
    out(&h.summary("RW2 Studio list (type, updated desc, 50)").row());
    Query {
        sql: sql.to_owned(),
        ds,
        arg: Some(TYPES[0].to_owned()),
    }
    .require_index(conn, "RW2", "documents_type_upd")
    .await
}

/// RW3's query over the field expression `doc`, ordered by date then id
/// (a total order, so every plan must return the same list).
fn rw3_sql(doc: &str, limit: &str) -> String {
    format!(
        "SELECT id, body::text FROM documents WHERE dataset_id = $1 AND type = 'article'
            AND ({doc} #>> '{{category,_ref}}') COLLATE \"C\" = $2
          ORDER BY ({doc} ->> 'publishedAt') COLLATE \"C\" DESC, id {limit}"
    )
}

/// RW3 timed with and without `documents_ref_pub`; the full ordered
/// result must be the same with the index, without it, and (L-text-shadow)
/// through `body::jsonb` instead of `idx`.
pub(crate) async fn rw3(
    ctx: &Ctx,
    env: &Env,
    conn: &mut PgConnection,
    layout: Layout,
) -> Result<()> {
    let ds = env.datasets[0];
    let query = |doc: &str, limit: &str| Query {
        sql: rw3_sql(doc, limit),
        ds,
        arg: Some(category_id(0)),
    };
    let doc = layout.doc_expr();
    let limited = query(doc, "LIMIT 20");
    let full = query(doc, "");
    limited
        .require_index(conn, "RW3", "documents_ref_pub")
        .await?;
    let (h, with_top) = limited.timed(conn, runs(ctx)).await?;
    out(&h
        .summary("RW3 reference + date order, with documents_ref_pub")
        .row());
    let with_all = full.ids(conn).await?;
    if with_all.is_empty() {
        bail!("RW3: no article in category {}", category_id(0));
    }
    let through_body = query(Layout::LJson.doc_expr(), "").ids(conn).await?;
    sqlx::query("DROP INDEX documents_ref_pub")
        .execute(&mut *conn)
        .await?;
    let (h, without_top) = limited.timed(conn, runs(ctx)).await?;
    out(&h.summary("RW3 without documents_ref_pub").row());
    let without_all = full.ids(conn).await?;
    if with_top != without_top || with_all != without_all {
        bail!(
            "RW3: the index changes the result ({} vs {} rows; first 20 equal: {})",
            with_all.len(),
            without_all.len(),
            with_top == without_top
        );
    }
    if through_body != with_all {
        bail!(
            "RW3: {:?} and body::jsonb disagree ({} vs {} rows)",
            layout,
            with_all.len(),
            through_body.len()
        );
    }
    out(&format!(
        "RW3 parity: {} rows, the same ordered list with and without the index and through body::jsonb",
        with_all.len()
    ));
    Ok(())
}
