//! Count-only import telemetry. This module is the entire span/event export
//! allowlist for the command. No source path, tenant, job, id or error text.

use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Context as _;
use liberty_api::telemetry::{Attribute, AttributeValue, Recorder};
use liberty_core::Limits;
use liberty_core::telemetry::{AttributeKey, Counter};
use liberty_import::{ImportProgress, ImportStatus};
use tracing::Instrument as _;

use super::{ImportConfig, execute};
use crate::runtime::Threads;
use crate::telemetry::{self, Logging};

#[derive(Debug)]
struct Progress(Arc<dyn Recorder>);

impl ImportProgress for Progress {
    fn committed(&self, writes: u64) {
        self.0.add(Counter::ImportWrites, writes, &[]);
    }

    fn processed_asset(&self) {
        self.0.add(Counter::ImportAssetFiles, 1, &[]);
    }
}

/// Flush on all exits, preserving the report's exit status on collector outages.
pub(crate) async fn run(
    config: ImportConfig,
    logging: Logging,
    threads: Threads,
) -> anyhow::Result<ExitCode> {
    let export = config
        .telemetry
        .configured()
        .context("invalid telemetry configuration")?;
    let limits = Limits::DEFAULT.telemetry;
    let Some(export) = export else {
        crate::command::log_to_stderr(logging)?;
        return execute(config, None, threads).await.map(exit);
    };
    let (_, pipeline) = telemetry::start(Some(&export), limits)?;
    if let Err(error) = logging.install_reporting(limits, pipeline.layers(), module_path!()) {
        pipeline.shutdown().await.log();
        return Err(error).context("cannot install the log subscriber");
    }
    let counts = pipeline.counts();
    let progress = counts
        .as_ref()
        .map(|counts| Arc::new(Progress(Arc::clone(counts))) as Arc<dyn ImportProgress>);
    let span = tracing::info_span!("liberty.import", liberty.outcome = tracing::field::Empty);
    let result = execute(config, progress, threads)
        .instrument(span.clone())
        .await;
    // Only the class is exported. Return the original error after the flush.
    let outcome = if let Ok(status) = &result {
        match status {
            ImportStatus::Complete => "complete",
            ImportStatus::Failed => "failed",
        }
    } else {
        "error"
    };
    if let Some(counts) = counts {
        counts.add(
            Counter::ImportAttempts,
            1,
            &[Attribute {
                key: AttributeKey::LibertyOutcome,
                value: AttributeValue::Static(outcome),
            }],
        );
    }
    span.record("liberty.outcome", outcome);
    tracing::info!(parent: &span, liberty.outcome = outcome, "import finished");
    drop(span);
    pipeline.shutdown().await.log();
    result.map(exit)
}

fn exit(status: ImportStatus) -> ExitCode {
    if status.is_success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
