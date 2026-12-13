//! The export pipeline end to end, against an in-test OTLP/HTTP collector
//! (`receiver`): metrics through the recording port, spans and log records
//! through the subscriber of an in-process Liberty, the stdout lines, and
//! the shutdown. Every flag is given on the command line (which clap
//! prefers to a variable) and the environment lookup is injected, so the
//! shell's `OTEL_*` variables never reach the flags.

mod assets;
mod logs;
mod metrics;
mod propagation;
mod query;
mod receiver;
mod redaction;
mod request;
mod shutdown;
mod traces;
mod warn_limit;

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::Parser;
use liberty_core::{Limits, TelemetryLimits};
use liberty_store::{DatabaseUrl, Store, StoreConfig, StoreOptions};
use liberty_testkit::{TestServer, offline_builder, spawn_server};
use tracing::Dispatch;

use super::logs::{BoxedLayer, LogFormat, Logging, WarnLimit};
use super::pipeline::Pipeline;
use super::start;
use crate::config::{OtlpExport, ServeConfig};

#[derive(Debug, Parser)]
struct Cli {
    #[command(flatten)]
    config: ServeConfig,
}

const UNUSED_DATABASE: &str = "postgres://unused@127.0.0.1:1/x";

/// Observable pool and admission limits without a live PostgreSQL server.
fn lazy_store() -> Store {
    Store::connect_lazy(&StoreConfig {
        database_url: DatabaseUrl::new(UNUSED_DATABASE.to_owned()),
        max_connections: 10,
        acquire_timeout: Duration::from_secs(1),
        options: StoreOptions::TEST,
    })
    .unwrap()
}

fn observables(
    pipeline: &mut Pipeline,
    state: &liberty_api::AppState,
    store: &Store,
    has_blob_gc: bool,
) -> Option<liberty_api::telemetry::GcTelemetry> {
    let reader = Arc::new(crate::metrics_reader::SystemMetricsReader::new(
        store.clone(),
    ));
    super::register_observables(pipeline, state, store, reader, has_blob_gc)
}

/// The export `args` describe, after `--database-url` and with service
/// name `liberty-test`.
fn export(args: &[&str]) -> OtlpExport {
    let base = [
        "liberty",
        "--database-url",
        UNUSED_DATABASE,
        "--service-name",
        "liberty-test",
    ];
    let config = Cli::try_parse_from(base.iter().chain(args)).unwrap().config;
    config.telemetry.export(|_| None).unwrap().unwrap()
}

/// Limits whose export fails, and whose shutdown gives up, within a
/// second: a black-holed collector costs a test one second.
const QUICK: TelemetryLimits = TelemetryLimits {
    export_timeout: Duration::from_millis(500),
    shutdown_deadline: Duration::from_millis(900),
    ..Limits::DEFAULT.telemetry
};

/// Stdout lines written so far, shared with the subscriber.
#[derive(Debug, Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);

impl Lines {
    /// Every line written so far.
    fn lines(&self) -> Vec<String> {
        let bytes = self.0.lock().unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        text.lines().map(str::to_owned).collect()
    }
}

impl io::Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The subscriber `serve` installs, filtered by `filter`, with `exporting`
/// layers, writing `format` lines into the returned [`Lines`].
fn subscriber(format: LogFormat, filter: &str, exporting: Vec<BoxedLayer>) -> (Dispatch, Lines) {
    let lines = Lines::default();
    let writer = lines.clone();
    let logging = Logging::new(format, Some(filter.into())).unwrap();
    let limit = WarnLimit::new(Limits::DEFAULT.telemetry, None);
    let subscriber = logging.subscriber(exporting, limit, move || writer.clone(), false);
    (Dispatch::new(subscriber), lines)
}

/// An in-process Liberty (no database) exporting as `export` says, with
/// the subscriber it would install.
struct Observed {
    server: TestServer,
    pipeline: Pipeline,
}

/// Starts an [`Observed`] Liberty; its subscriber is the default of the
/// calling thread while the returned guard lives (tests run on a
/// current-thread runtime, so the server's tasks see it too).
async fn observe(
    export: &OtlpExport,
    limits: TelemetryLimits,
    filter: &str,
) -> (Observed, tracing::dispatcher::DefaultGuard) {
    let (telemetry, pipeline) = start(Some(export), limits).unwrap();
    let (dispatch, _) = subscriber(LogFormat::Json, filter, pipeline.layers());
    let guard = tracing::dispatcher::set_default(&dispatch);
    let state = offline_builder().telemetry(telemetry).build().unwrap();
    let server = spawn_server(state).await;
    (Observed { server, pipeline }, guard)
}
