//! B12 (WPD §3.A): fallback A's lease failover. First a deterministic
//! fencing probe (a writer whose lease was taken over is refused with
//! OL010 and cannot renew), then a load step that kills the owner of the
//! dataset halfway: the longest acknowledgement is the unavailability
//! window, and the parity check proves nothing was lost or doubled.

use anyhow::{Result, bail};
use sqlx::Connection;

use super::env::{Ctx, Env};
use super::pipeline::schema;
use super::protocol::repeat::certified_once;
use super::step::{Step, run_step};
use crate::cli::WritePath;
use crate::path::DbCode;
use crate::report::{Verdict, out, verdict_table};

/// WPD §9 B12: write-unavailability window ≤ TTL (5 s) + 1 s.
const WINDOW_MS: f64 = 6_000.0;

/// B12.
pub(crate) async fn b12(ctx: &Ctx) -> Result<()> {
    out("\n## B12: single-writer lease failover (A)\n");
    let env = Env::prepare(ctx, schema(ctx, WritePath::SingleWriter, 1)).await?;
    let result = run(ctx, &env).await;
    env.finish(ctx).await?;
    result
}

async fn run(ctx: &Ctx, env: &Env) -> Result<()> {
    let fencing = fencing(env).await?;
    if verdict_table("probe", &[("stale epoch after a takeover", fencing)]) > 0 {
        bail!("B12: the fencing probe failed");
    }
    let step = Step {
        kill_at_half: true,
        ..Step::pipeline("B12: A, the dataset owner killed halfway", ctx.args.rate)
    };
    // Keep the entire load step out of the quiet gate's nested future.
    let load = Box::pin(run_step(ctx, env, &step));
    let result = certified_once(ctx, &step.title, load).await?;
    result.require_valid(&step.title)?;
    let takeovers: i64 = result.epochs.iter().map(|(_, e)| e - 1).sum();
    out(&format!(
        "lease epochs at the end {:?}: {takeovers} takeover(s) for one planned kill",
        result.epochs
    ));
    if takeovers < 1 {
        bail!("B12: the owner was killed but no node took the lease over");
    }
    let window = result.headline.ack_max;
    let text = format!(
        "longest acknowledgement (scheduled → response) {window:.0} ms ≤ TTL + 1 s = {WINDOW_MS:.0} ms; shed at admission {}",
        result.headline.shed
    );
    let verdict = if window <= WINDOW_MS {
        Verdict::Pass(text)
    } else {
        Verdict::Fail(text)
    };
    verdict_table("B12 target", &[("write-unavailability window", verdict)]);
    Ok(())
}

/// Node `stale` holds the lease, it expires, node `fresh` takes it over:
/// a batch and a renewal from `stale` must both be refused.
async fn fencing(env: &Env) -> Result<Verdict> {
    let ds = env.datasets[0];
    let mut conn = env.db.connect("bench-b12-fencing").await?;
    let acquire = "SELECT liberty_write.acquire_lease($1, $2, 'bench', '5 s')";
    let stale: Option<i64> = sqlx::query_scalar(acquire)
        .bind(ds)
        .bind("stale")
        .fetch_one(&mut conn)
        .await?;
    let Some(stale) = stale else {
        bail!("B12: a free lease was not granted")
    };
    sqlx::query(
        "UPDATE dataset_lease SET expires_at = now() - interval '1 s' WHERE dataset_id = $1",
    )
    .bind(ds)
    .execute(&mut conn)
    .await?;
    let fresh: Option<i64> = sqlx::query_scalar(acquire)
        .bind(ds)
        .bind("fresh")
        .fetch_one(&mut conn)
        .await?;
    let batch = sqlx::query(
        "SELECT * FROM liberty_write.commit_batch($1, 'stale', $2, 'bench', '{}', '{}', '{}', '{}',
                                                  '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}')",
    )
    .bind(ds)
    .bind(stale)
    .execute(&mut conn)
    .await;
    let renewed: bool = sqlx::query_scalar("SELECT liberty_write.renew_lease($1, 'stale', $2)")
        .bind(ds)
        .bind(stale)
        .fetch_one(&mut conn)
        .await?;
    // Leave the dataset unowned for the load step's nodes.
    for table in [
        "DELETE FROM dataset_lease WHERE dataset_id = $1",
        "DELETE FROM dataset_writer WHERE dataset_id = $1",
    ] {
        sqlx::query(table).bind(ds).execute(&mut conn).await?;
    }
    conn.close().await?;
    let fenced = match &batch {
        Err(error) => DbCode::of(error) == Some(DbCode::Fenced),
        Ok(_) => false,
    };
    Ok(match (fresh, fenced, renewed) {
        (Some(epoch), true, false) if epoch > stale => Verdict::Pass(format!(
            "epoch {stale} → {epoch}; the stale batch got OL010, its renewal false"
        )),
        _ => Verdict::Fail(format!(
            "takeover epoch {fresh:?} (stale {stale}); batch {batch:?}; stale renewal {renewed}"
        )),
    })
}
