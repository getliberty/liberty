//! The workloads that need an expression index (W3, W6), measured before
//! the indexes exist, over HTTP: no index reads their order, so the store
//! returns every filtered row and the evaluator sorts them (pushdown
//! decision 2026-12-04, I4). A workload the scan limit refuses is reported
//! as refused, not timed; any other failure fails the run.

use std::sync::Arc;

use anyhow::Result;
use liberty_store::Store;
use storage_spike::generate::Layout;
use storage_spike::progress;
use storage_spike::stats::Summary;

use crate::http::{Http, Rejected};
use crate::load::DATASET;
use crate::measure::{SLOW_WARMUPS, Target, single, summary};
use crate::run::{Settings, http_shutdown};
use crate::workloads::{WORKLOADS, draw};

/// What the unindexed runs gave: timings, and the workloads refused.
#[derive(Default)]
pub(crate) struct Unindexed {
    pub(crate) rows: Vec<Summary>,
    pub(crate) refused: Vec<String>,
}

/// Times every indexed workload over a server on `store` (without the
/// expression indexes, or the registry of them).
pub(crate) async fn measure(
    store: &Store,
    layout: &Layout,
    settings: &Settings,
) -> Result<Unindexed> {
    let http = Arc::new(Http::start(store.clone(), DATASET).await?);
    let target = Target::Http(Arc::clone(&http));
    let mut out = Unindexed::default();
    for workload in WORKLOADS.iter().filter(|w| w.uses_expression_index()) {
        progress(&format!("{} without index", workload.id));
        let requests = draw(
            workload,
            layout,
            0x51_0002,
            SLOW_WARMUPS + settings.slow_runs,
        )?;
        match single(&target, &requests, SLOW_WARMUPS).await {
            Ok(timed) => out.rows.push(summary(
                workload,
                &target,
                1,
                &timed,
                "no expression index: the evaluator sorts",
                " (no index)",
            )),
            Err(error) if is_scan_limit(&error) => out.refused.push(format!(
                "{} (no index): refused by the scan limit (400)",
                workload.id
            )),
            Err(error) => return Err(error),
        }
    }
    drop(target);
    http_shutdown(http).await?;
    Ok(out)
}

fn is_scan_limit(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<Rejected>()
        .is_some_and(Rejected::is_scan_limit)
}
