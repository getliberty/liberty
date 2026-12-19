//! B13 (WPD §5): history reads right after the acknowledgement, under D*.
//! `getDocumentAtRevision` walks the document's revision chain back from
//! its current revision through `txn_index.prev_revs` (no seq needed) and
//! applies each transaction's revert effect; `transactions?toTransaction`
//! needs seqs, so a still-pending target is sequenced inline first. Each
//! round writes three revisions of one document and reads all three back
//! at once; every result is checked (`_rev` equals the asked revision).
//! Rounds alternate between a drained queue and a pending one.

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use liberty_value::Value;
use serde_json::json;
use sqlx::{Connection, PgConnection};

use super::env::{Ctx, Env};
use super::pipeline::schema;
use crate::cli::WritePath;
use crate::measure::{Latency, Probe, Summary};
use crate::path::plan::{DocPatch, WriteRequest};
use crate::path::{CommitOutcome, DStarWriter};
use crate::report::out;
use crate::setup::docgen::doc_id;

/// What the reads found.
#[derive(Debug, Default)]
struct Tally {
    missing: u64,
    wrong: u64,
    inline_sequenced: u64,
}

/// B13.
pub(crate) async fn b13(ctx: &Ctx) -> Result<()> {
    out("\n## B13: history reads right after the acknowledgement (D*)\n");
    let env = Env::prepare(ctx, schema(ctx, WritePath::DStar, 1)).await?;
    let result = run(ctx, &env).await;
    env.finish(ctx).await?;
    result
}

async fn run(ctx: &Ctx, env: &Env) -> Result<()> {
    let ds = env.datasets[0];
    let rounds = if ctx.args.smoke { 40 } else { 2_000 };
    let writer = DStarWriter {
        pool: env.db.pool(2, "bench-b13-writer").await?,
        layout: env.spec.layout,
        probe: Arc::new(Probe::new(1)?),
        skew: time::Duration::ZERO,
    };
    let mut conn = env.db.connect("bench-b13-reader").await?;
    let (mut at_revision, mut to_transaction) = (Latency::new()?, Latency::new()?);
    let mut tally = Tally::default();
    for round in 0..rounds {
        let doc = doc_id(round % ctx.args.docs);
        let mut revs = Vec::with_capacity(3);
        for edit in 0..3 {
            let patch = DocPatch::set(
                &doc,
                &json!({"title": format!("round {round} edit {edit}")}),
                None,
            )?;
            let req = WriteRequest {
                ds,
                txn: uuid::Uuid::now_v7().to_string(),
                docs: vec![patch],
                family_lock: false,
            };
            let outcome = writer.write(&req).await?;
            if !matches!(outcome, CommitOutcome::Committed { .. }) {
                bail!("B13 write {} answered {}", req.txn, outcome.label());
            }
            revs.push(req.txn);
        }
        if round % 2 == 0 {
            drain(&mut conn, ds).await?;
        }
        for rev in &revs {
            let started = Instant::now();
            match document_at(&mut conn, ds, &doc, rev).await? {
                None => tally.missing += 1,
                Some(body) if body.get("_rev").and_then(Value::as_str) != Some(rev.as_str()) => {
                    tally.wrong += 1;
                }
                Some(_) => {}
            }
            at_revision.record(started.elapsed());
            let started = Instant::now();
            match transactions_to(&mut conn, ds, &doc, rev, &mut tally).await? {
                Some(last) if last == *rev => {}
                Some(_) => tally.wrong += 1,
                None => tally.missing += 1,
            }
            to_transaction.record(started.elapsed());
        }
    }
    conn.close().await?;
    writer.pool.close().await;
    out(&format!(
        "{rounds} rounds × 3 revisions, read back immediately\n"
    ));
    out(Summary::HEADER);
    out(&at_revision
        .summary("getDocumentAtRevision (chain walk + revert)")
        .row());
    out(&to_transaction
        .summary("transactions?toTransaction (inline sequence if pending)")
        .row());
    out(&format!(
        "\nmissing results {}, wrong results {}, inline sequencer calls {}",
        tally.missing, tally.wrong, tally.inline_sequenced
    ));
    if tally.missing + tally.wrong > 0 {
        bail!(
            "B13: {} missing and {} wrong history results",
            tally.missing,
            tally.wrong
        );
    }
    Ok(())
}

async fn drain(conn: &mut PgConnection, ds: i32) -> Result<()> {
    while sqlx::query_scalar::<_, i64>("SELECT stamped FROM liberty_write.sequence($1, 5000)")
        .bind(ds)
        .fetch_one(&mut *conn)
        .await?
        > 0
    {}
    Ok(())
}

/// The document `doc` as of revision `rev`, or `None` if `rev` is not in
/// its chain. Two round trips: the current body, then the chain's effects.
async fn document_at(
    conn: &mut PgConnection,
    ds: i32,
    doc: &str,
    rev: &str,
) -> Result<Option<Value>> {
    let (current_rev, body): (String, String) =
        sqlx::query_as("SELECT rev, body::text FROM documents WHERE dataset_id = $1 AND id = $2")
            .bind(ds)
            .bind(doc)
            .fetch_one(&mut *conn)
            .await?;
    let mut value = Value::from_slice(body.as_bytes()).with_context(|| format!("body of {doc}"))?;
    if current_rev == rev {
        return Ok(Some(value));
    }
    // Newest first: each step is one transaction on `doc` after `rev`.
    let chain: Vec<(String, Option<String>)> = sqlx::query_as(
        "WITH RECURSIVE chain (txn, depth) AS (
             SELECT $3::text, 0
           UNION ALL
             SELECT i.prev_revs[array_position(i.doc_ids, $2)], c.depth + 1
               FROM chain c JOIN txn_index i ON i.dataset_id = $1 AND i.txn_id = c.txn
              WHERE c.txn <> $4 AND c.depth < 10000)
         SELECT c.txn, l.effects -> $2 ->> 'revert'
           FROM chain c
           LEFT JOIN txn_index i ON i.dataset_id = $1 AND i.txn_id = c.txn
           LEFT JOIN txn_log l ON (l.dataset_id, l.txn_id, l.committed_at) = (i.dataset_id, i.txn_id, i.committed_at)
          ORDER BY c.depth",
    )
    .bind(ds)
    .bind(doc)
    .bind(&current_rev)
    .bind(rev)
    .fetch_all(&mut *conn)
    .await?;
    for (txn, revert) in chain {
        if txn == rev {
            return Ok(Some(value));
        }
        let revert = revert.ok_or_else(|| anyhow!("{txn} has no revert effect for {doc}"))?;
        let patch = liberty_mendoza::Patch::from_value(&Value::from_slice(revert.as_bytes())?)?;
        value = liberty_mendoza::apply_patch(&value, &patch)
            .with_context(|| format!("reverting {txn} on {doc}"))?;
    }
    Ok(None)
}

/// `transactions?toTransaction=rev` for `doc`: the last transaction id of
/// the listing (it must be `rev`), sequencing inline when `rev` is pending.
async fn transactions_to(
    conn: &mut PgConnection,
    ds: i32,
    doc: &str,
    rev: &str,
    tally: &mut Tally,
) -> Result<Option<String>> {
    let to = if let Some(to) = seq_of(conn, ds, rev).await? {
        to
    } else {
        tally.inline_sequenced += 1;
        drain(conn, ds).await?;
        let Some(to) = seq_of(conn, ds, rev).await? else {
            return Ok(None);
        };
        to
    };
    let last: Option<String> = sqlx::query_scalar(
        "SELECT s.txn_id FROM txn_seq s JOIN txn_index i USING (dataset_id, txn_id)
          WHERE s.dataset_id = $1 AND s.seq <= $2 AND i.doc_ids @> ARRAY[$3]::text[]
          ORDER BY s.seq DESC LIMIT 1",
    )
    .bind(ds)
    .bind(to)
    .bind(doc)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(last)
}

async fn seq_of(conn: &mut PgConnection, ds: i32, txn: &str) -> Result<Option<i64>> {
    Ok(
        sqlx::query_scalar("SELECT seq FROM txn_seq WHERE dataset_id = $1 AND txn_id = $2")
            .bind(ds)
            .bind(txn)
            .fetch_optional(conn)
            .await?,
    )
}
