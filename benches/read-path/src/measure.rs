//! Timing: one connection (sequential requests) and N concurrent
//! connections, client-observed latency in microseconds, same histogram
//! and summary rows as the storage spike; [`timings`] runs both for one
//! workload against one target.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use hdrhistogram::Histogram;
use storage_spike::generate::Layout;
use storage_spike::stats::{Summary, histogram, record};
use tokio::sync::Barrier;

use crate::direct::Direct;
use crate::http::Http;
use crate::report::verdict;
use crate::run::Settings;
use crate::workloads::{Request, Workload, draw};

/// Where requests go.
#[derive(Debug, Clone)]
pub(crate) enum Target {
    /// The in-process server, over HTTP.
    Http(Arc<Http>),
    /// The store, without HTTP.
    Direct(Arc<Direct>),
}

impl Target {
    /// Report label of the target.
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Http(_) => "http",
            Self::Direct(_) => "store plan",
        }
    }

    /// Runs one request to completion; any failure is an error.
    pub(crate) async fn run(&self, request: &Request) -> Result<()> {
        match self {
            Self::Http(http) => http.get(request).await.map(drop),
            Self::Direct(direct) => direct.run(request).await.map(drop),
        }
    }
}

/// A finished timing run.
#[derive(Debug)]
pub(crate) struct Timed {
    pub(crate) latencies: Histogram<u64>,
    pub(crate) wall: Duration,
}

/// Runs `requests` one after another; the first `warmups` are not recorded.
pub(crate) async fn single(target: &Target, requests: &[Request], warmups: usize) -> Result<Timed> {
    let mut latencies = histogram()?;
    let started = Instant::now();
    let mut measured_from = started;
    for (index, request) in requests.iter().enumerate() {
        if index == warmups {
            measured_from = Instant::now();
        }
        let begun = Instant::now();
        target.run(request).await?;
        if index >= warmups {
            record(&mut latencies, begun.elapsed());
        }
    }
    Ok(Timed {
        latencies,
        wall: measured_from.elapsed(),
    })
}

/// One task per element of `per_task`, each running its requests one after
/// another, all released together after their warm-ups.
pub(crate) async fn concurrent(
    target: &Target,
    per_task: Vec<Vec<Request>>,
    warmups: usize,
) -> Result<Timed> {
    let start = Arc::new(Barrier::new(per_task.len() + 1));
    let tasks: Vec<_> = per_task
        .into_iter()
        .map(|requests| {
            let (target, start) = (target.clone(), Arc::clone(&start));
            tokio::spawn(async move {
                let (warm, measured) = requests.split_at(warmups.min(requests.len()));
                let mut warmed = Ok(());
                for request in warm {
                    warmed = target.run(request).await;
                    if warmed.is_err() {
                        break;
                    }
                }
                // Always reach the barrier, or one failure hangs the rest.
                start.wait().await;
                warmed?;
                let mut latencies = histogram()?;
                for request in measured {
                    let begun = Instant::now();
                    target.run(request).await?;
                    record(&mut latencies, begun.elapsed());
                }
                anyhow::Ok(latencies)
            })
        })
        .collect();
    start.wait().await;
    let started = Instant::now();
    let mut merged = histogram()?;
    for task in tasks {
        let latencies = task.await.context("a measuring task panicked")??;
        merged.add(latencies)?;
    }
    Ok(Timed {
        latencies: merged,
        wall: started.elapsed(),
    })
}

/// Warm-ups of the runs that take seconds each.
pub(crate) const SLOW_WARMUPS: usize = 2;

/// The summary row of `timed`: `workload` against `target` over
/// `connections` connections.
pub(crate) fn summary(
    workload: &Workload,
    target: &Target,
    connections: usize,
    timed: &Timed,
    note: &str,
    variant: &str,
) -> Summary {
    let mode = if connections == 1 {
        format!("{}, 1 conn", target.label())
    } else {
        format!("{}, {connections} conc", target.label())
    };
    Summary::from_hist(
        &format!("{}{variant}", workload.id),
        &mode,
        &timed.latencies,
        timed.wall,
        note.to_owned(),
    )
}

/// Timings of `workload` against `target`: with `long`, `runs` requests on
/// one connection and the concurrent pass; otherwise only `slow_runs`
/// requests on one connection (each takes long).
pub(crate) async fn timings(
    target: &Target,
    workload: &Workload,
    data: &Layout,
    settings: &Settings,
    long: bool,
    rows: &mut Vec<Summary>,
) -> Result<()> {
    let (warmups, runs) = if long {
        (settings.warmups, settings.runs)
    } else {
        (SLOW_WARMUPS, settings.slow_runs)
    };
    let one = draw(workload, data, 0x51_0001, warmups + runs)?;
    let timed = single(target, &one, warmups).await?;
    let p99_ms = timed.latencies.value_at_quantile(0.99) as f64 / 1000.0;
    let store_only = matches!(target, Target::Direct(_));
    let verdict = verdict(workload, p99_ms, store_only);
    let note = if long {
        verdict
    } else {
        format!("full scan, {runs} runs. {verdict}")
    };
    rows.push(summary(workload, target, 1, &timed, &note, ""));
    if long {
        let warm = warmups.min(10);
        let per_task = (0..settings.conc)
            .map(|task| {
                draw(
                    workload,
                    data,
                    0xC0_0100 + task as u64,
                    warm + settings.conc_runs,
                )
            })
            .collect::<Result<_>>()?;
        let timed = concurrent(target, per_task, warm).await?;
        rows.push(summary(workload, target, settings.conc, &timed, "", ""));
    }
    Ok(())
}
