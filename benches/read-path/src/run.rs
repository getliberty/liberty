//! One benchmark run over a prepared database: load, parity, counters,
//! timing, report. The CLI (`main.rs`) and the smoke test both call
//! [`run`]; they differ only in size and in who owns the database.
//!
//! Two targets measure every workload: HTTP (the real router: the evaluator
//! pushes the filter, an index-read order and the page of each scan of
//! `*`) and the "store plan" (`Direct::run`: `fetch_in`, or the
//! `ScanRequest` the evaluator issues; store only, it leaves out the
//! evaluator and HTTP; for complex workloads, the evaluator over the
//! store). Over-budget HTTP requests use the slow run count. The report
//! identifies full scans, extra statements and scan-limit refusals. An
//! HTTP failure or missed budget fails the run.

use std::sync::Arc;

use anyhow::{Result, bail};
use liberty_store::{PushdownMode, Store};
use sqlx::PgPool;
use storage_spike::generate::Layout;
use storage_spike::progress;

use crate::direct::Direct;
use crate::gate::counters::count;
use crate::gate::state::{HttpState, gates};
use crate::http::Http;
use crate::load::{self, DATASET, PARITY_DATASET, scope};
use crate::measure::{Target, timings};
use crate::parity;
use crate::report::Report;
use crate::unindexed::{self, Unindexed};
use crate::workloads::WORKLOADS;
use bench_support::foreign::{Foreign, Sampler};

/// Datasets up to this size are also the parity dataset: pushdown off reads
/// every document, which the 128 MiB scan share refuses at 20,000.
const PARITY_MAX_DOCS: u64 = PARITY_DOCS;
/// Size of the separate parity dataset beside a larger measured one.
const PARITY_DOCS: u64 = 5_000;

/// How big and how long.
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    pub(crate) docs: u64,
    pub(crate) runs: usize,
    pub(crate) warmups: usize,
    pub(crate) conc: usize,
    pub(crate) conc_runs: usize,
    pub(crate) slow_runs: usize,
    pub(crate) parity_samples: usize,
    /// Skip the runs without expression indexes.
    pub(crate) skip_unindexed: bool,
}

/// What a run needs: two stores over one database (pushdown on, and off
/// for parity) and a pool for DDL and settings.
#[derive(Debug, Clone)]
pub(crate) struct Env {
    pub(crate) on: Store,
    pub(crate) off: Store,
    pub(crate) pool: PgPool,
}

/// What a run produced.
#[derive(Debug)]
pub(crate) struct Output {
    pub(crate) report: Report,
    /// CPU of other processes from the start of the timed phases to their end.
    pub(crate) observed: Foreign,
    /// Counter budgets that were exceeded (a failed gate fails the run).
    pub(crate) gate_failures: Vec<String>,
}

/// The whole benchmark. Parity failures are errors; counter-budget
/// failures are collected in the output (the report is still produced).
pub(crate) async fn run(env: &Env, settings: &Settings) -> Result<Output> {
    let mut report = Report::default();
    report.title("Read-path benchmark");

    // Load.
    let layout = Arc::new(Layout::new(settings.docs));
    let ds = load::create_dataset(&env.on, DATASET).await?;
    progress(&format!("loading {} documents", layout.total()));
    let import = load::import(&env.on, &ds, &layout).await?;
    let mut loaded = vec![format!(
        "{} documents through `Store::import` in {:.1} s",
        layout.total(),
        import.as_secs_f64()
    )];
    let (parity_dataset, parity_layout) = if layout.total() <= PARITY_MAX_DOCS {
        (DATASET, Layout::new(settings.docs))
    } else {
        let parity_ds = load::create_dataset(&env.on, PARITY_DATASET).await?;
        let small = Arc::new(Layout::new(PARITY_DOCS));
        load::import(&env.on, &parity_ds, &small).await?;
        loaded.push(format!("{PARITY_DOCS} documents in the parity dataset"));
        (PARITY_DATASET, Layout::new(PARITY_DOCS))
    };
    load::analyze(&env.pool).await?;

    report.section("Postgres settings");
    report.bullets(&load::settings(&env.pool).await?);
    report.section("Load");
    report.bullets(&loaded);

    // Without the expression indexes (W3, W6).
    let sampler = Sampler::start();
    let unindexed = if settings.skip_unindexed {
        Unindexed::default()
    } else {
        unindexed::measure(&env.on, &layout, settings).await?
    };
    let (indexes, sort_keys) = load::create_indexes(&env.pool).await?;
    let indexed = env.on.clone().with_sort_key_indexes(sort_keys);

    // Parity before timing (a hard failure), indexed: split orders too.
    progress("parity");
    let on = Direct::new(indexed.clone(), scope(parity_dataset)?);
    let off = Direct::new(env.off.clone(), scope(parity_dataset)?);
    debug_assert_eq!(off.pushdown(), PushdownMode::Off);
    let samples = settings.parity_samples;
    let pushed = parity::pushed_equals_reference(&on, &off, &parity_layout, samples).await?;
    let parity_http = Http::start(indexed.clone(), parity_dataset).await?;
    let over_http =
        parity::http_equals_evaluator(&parity_http, &on, &parity_layout, samples).await?;
    parity_http.shutdown().await;
    report.section("Parity (checked before any indexed timing; a mismatch fails the run)");
    report.bullets(&[
        format!("pushed store request = GROQ evaluator over the unpushed store: {pushed} requests"),
        format!("HTTP body = GROQ evaluator result: {over_http} requests"),
    ]);

    let http = Arc::new(Http::start(indexed.clone(), DATASET).await?);
    let over_http = Target::Http(Arc::clone(&http));
    let over_store = Target::Direct(Arc::new(Direct::new(indexed, scope(DATASET)?)));
    report.line(&format!(
        "\nExpression indexes built in {:.1} s.",
        indexes.as_secs_f64()
    ));

    // Counters.
    progress("counters");
    let mut counted = Vec::new();
    for workload in &WORKLOADS {
        let store = count(&over_store, workload, &layout).await?;
        let state = HttpState::classify(workload, count(&over_http, workload, &layout).await)?;
        counted.push((store, state));
    }
    let gate_failures = gates(&counted);

    // Timing.
    let mut rows = Vec::new();
    for (workload, (_, state)) in WORKLOADS.iter().zip(&counted) {
        progress(&format!("{} through the store", workload.id));
        timings(&over_store, workload, &layout, settings, true, &mut rows).await?;
        progress(&format!("{} over http: {}", workload.id, state.describe()));
        match state {
            HttpState::Pushed(_) => {
                timings(&over_http, workload, &layout, settings, true, &mut rows).await?;
            }
            HttpState::FullScan(_) | HttpState::ExtraStatements(_) => {
                timings(&over_http, workload, &layout, settings, false, &mut rows).await?;
            }
            HttpState::ScanLimit => {}
        }
    }
    let observed = sampler.finish().await?;

    report.section("Workloads");
    report.bullets(
        &WORKLOADS
            .iter()
            .map(|w| format!("{}: {}", w.id, w.what))
            .collect::<Vec<_>>(),
    );
    report.section("Counters per request (deterministic)");
    report.line("Statements and rows are what the store sent to and read from PostgreSQL for one request; allocations are the whole process (client and server, in-process). The budget gates both the store and HTTP counters; the HTTP path column says how each ran.\n");
    report.grid(
        &[
            "workload",
            "store plan statements",
            "store plan rows",
            "store plan allocs",
            "http statements",
            "http rows",
            "http allocs",
            "http path",
        ],
        &WORKLOADS
            .iter()
            .zip(&counted)
            .map(|(w, (store, state))| {
                let [statements, rows, allocs] = match state.cost() {
                    Some(c) => [
                        c.statements.to_string(),
                        c.rows.to_string(),
                        c.allocations.to_string(),
                    ],
                    None => ["-".to_owned(), "-".to_owned(), "-".to_owned()],
                };
                vec![
                    w.id.to_owned(),
                    store.statements.to_string(),
                    store.rows.to_string(),
                    store.allocations.to_string(),
                    statements,
                    rows,
                    allocs,
                    state.describe().to_owned(),
                ]
            })
            .collect::<Vec<_>>(),
    );
    report.section("Latency (client-observed ms)");
    report.line(&format!(
        "{} runs after {} warm-ups on one connection; {} connections x {} runs concurrently. Rows noted full scan ran {} times.\n",
        settings.runs, settings.warmups, settings.conc, settings.conc_runs, settings.slow_runs
    ));
    report.table(&rows);
    if !unindexed.rows.is_empty() || !unindexed.refused.is_empty() {
        report.section("Without expression indexes (over HTTP)");
        report.table(&unindexed.rows);
        report.bullets(&unindexed.refused);
    }
    drop((over_http, over_store));
    http_shutdown(http).await?;
    Ok(Output {
        report,
        observed,
        gate_failures,
    })
}

/// Shuts the server down; it must no longer be shared.
pub(crate) async fn http_shutdown(http: Arc<Http>) -> Result<()> {
    match Arc::try_unwrap(http) {
        Ok(http) => {
            http.shutdown().await;
            Ok(())
        }
        Err(_) => bail!("the HTTP server is still referenced at shutdown"),
    }
}

#[cfg(test)]
mod tests {
    use liberty_store::PushdownMode;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    use super::{Env, Settings, run};
    use crate::load::open_pool_store;

    /// The smoke size: every workload end to end (parity, counters, timing)
    /// on 2,000 documents in a throw-away database, with the counter gates.
    #[sqlx::test]
    async fn smoke_run_passes_parity_and_counter_gates(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
    ) {
        let env = Env {
            on: open_pool_store(pool.clone(), &connect, 8, PushdownMode::On),
            off: open_pool_store(pool.clone(), &connect, 2, PushdownMode::Off),
            pool: pool.max_connections(2).connect_with(connect).await.unwrap(),
        };
        let settings = Settings {
            docs: 2_000,
            runs: 10,
            warmups: 2,
            conc: 3,
            conc_runs: 3,
            slow_runs: 2,
            parity_samples: 3,
            skip_unindexed: false,
        };
        let output = run(&env, &settings).await.unwrap();
        assert!(
            output.gate_failures.is_empty(),
            "{:#?}",
            output.gate_failures
        );
    }
}
