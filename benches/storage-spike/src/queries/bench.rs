//! The benchmark harness: one query on dedicated connections, single and
//! concurrent, into a summary row.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use sqlx::PgPool;
use tokio::sync::Barrier;
use tokio::task::JoinSet;

use super::run::run_once;
use super::sql::Query;
use crate::generate::{Layout, Rng};
use crate::stats::{Summary, histogram, record};

/// Runs `q` on `workers` dedicated connections, `runs` measured iterations each after `warmup`.
pub(crate) async fn bench(
    pool: &PgPool,
    layout: &Arc<Layout>,
    q: Query,
    workers: usize,
    runs: usize,
    warmup: usize,
    vary: bool,
) -> Result<Summary> {
    let barrier = Arc::new(Barrier::new(workers));
    let mut set = JoinSet::new();
    for w in 0..workers {
        let (pool, layout, barrier) = (pool.clone(), layout.clone(), barrier.clone());
        set.spawn(async move {
            let mut conn = pool.acquire().await?;
            let mut rng = Rng::new(0x00C0_FFEE + w as u64 * 7919 + q as u64);
            for _ in 0..warmup {
                run_once(&mut conn, q, &layout, &mut rng, vary).await?;
            }
            barrier.wait().await;
            let (mut h, mut rows, start) = (histogram()?, 0usize, Instant::now());
            for _ in 0..runs {
                let t = Instant::now();
                rows += run_once(&mut conn, q, &layout, &mut rng, vary).await?;
                record(&mut h, t.elapsed());
            }
            anyhow::Ok((h, rows, start.elapsed()))
        });
    }
    let (mut all, mut rows, mut wall) = (histogram()?, 0usize, Duration::ZERO);
    while let Some(r) = set.join_next().await {
        let (h, n, el) = r??;
        all.add(&h)?;
        rows += n;
        wall = wall.max(el);
    }
    let mode = if workers == 1 {
        "single".to_owned()
    } else {
        format!("{workers} conc.")
    };
    let per = rows as f64 / all.len().max(1) as f64;
    let note = if q == Query::Q2bAll {
        format!("{per:.0} candidates/run")
    } else {
        format!("{per:.1} rows/run")
    };
    Ok(Summary::from_hist(q.label(), &mode, &all, wall, note))
}
