//! [`start`] builds the export pipeline the flags describe, one provider
//! per exported signal, and the API's [`Telemetry`] over it;
//! [`Pipeline::layers`] are the subscriber layers that feed it, and
//! `Pipeline::shutdown` (`shutdown.rs`) flushes and stops it.
//!
//! The three exporters share one HTTP client and one resource. Every
//! setting the SDK would otherwise take from an `OTEL_*` variable is set
//! here in code (protocol, timeout, interval, temporality, batching, span
//! limits, an empty resource plus our attributes), and the variables
//! themselves are refused at startup (`config::telemetry`), so the flags
//! are the only configuration path.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use liberty_api::telemetry::{Recorder, Telemetry};
use liberty_core::telemetry::ObservableCounter;
use liberty_core::{Limits, TelemetryLimits};
use opentelemetry::KeyValue;
use opentelemetry::metrics::MeterProvider as _;
use opentelemetry_otlp::{
    ExporterBuildError, LogExporter, MetricExporter, Protocol, SpanExporter, WithExportConfig,
    WithHttpConfig,
};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider, Temporality};
use opentelemetry_sdk::trace::SdkTracerProvider;

use super::http_client::UreqClient;
use super::logs::{self, BoxedLayer, Logging};
use super::observed::Observed;
use super::recorder::OtelRecorder;
use super::traces::{self, W3cPropagation};
use crate::config::{OtlpExport, Signal};

/// Install one server subscriber and flush the providers on every exit,
/// including startup errors and signal-driven shutdown.
pub(crate) async fn serve(
    export: Option<OtlpExport>,
    logging: Logging,
    run: impl AsyncFnOnce(Telemetry, &mut Pipeline) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let limits = Limits::DEFAULT.telemetry;
    let (telemetry, mut pipeline) = start(export.as_ref(), limits)?;
    let log_guard = match logging.install(pipeline.layers(), pipeline.counts(), limits) {
        Ok(guard) => guard,
        Err(error) => {
            // The exporter threads have started: stop them on this path too.
            pipeline.shutdown().await.log();
            return Err(error).context("cannot install the log subscriber");
        }
    };
    if let Some(export) = &export {
        let origin = |signal| {
            export
                .endpoints
                .origin(signal)
                .unwrap_or_else(|| "off".to_owned())
        };
        tracing::info!(
            traces = %origin(Signal::Traces),
            metrics = %origin(Signal::Metrics),
            logs = %origin(Signal::Logs),
            headers = ?export.headers,
            "exporting telemetry over OTLP"
        );
    }
    let served = run(telemetry, &mut pipeline).await;
    // A collector outage must not turn a clean stop into a failed one (the
    // SDK must not crash the application): the report logs every lost
    // signal and undelivered export at `error`, the exit status stays.
    pipeline.shutdown().await.log();
    // Last: the report above is written before the line writer stops.
    drop(log_guard);
    served
}

/// The instrumentation scope every Liberty instrument and span is
/// created in.
pub(super) const SCOPE: &str = "liberty";

/// A running export pipeline: a provider per exported signal (none when
/// telemetry is off).
#[derive(Debug)]
pub(crate) struct Pipeline {
    pub(super) tracers: Option<SdkTracerProvider>,
    pub(super) meters: Option<SdkMeterProvider>,
    pub(super) loggers: Option<SdkLoggerProvider>,
    pub(super) client: Option<Arc<UreqClient>>,
    pub(super) deadline: Duration,
    pub(super) flush_deadline: Duration,
    /// The recorder over `meters`, shared with the log counters.
    recorder: Option<Arc<OtelRecorder>>,
    /// The observable instruments registered on `meters` (`observe`).
    pub(super) observed: Vec<Observed>,
}

/// The exporter for `signal` could not be built.
#[derive(Debug, thiserror::Error)]
#[error("cannot start the OTLP {} exporter: {source}", signal.name())]
pub(crate) struct TelemetryStartError {
    signal: Signal,
    source: ExporterBuildError,
}

/// The API's telemetry and the pipeline it records into: with no export,
/// [`Telemetry::disabled`] and an empty pipeline, so no exporter thread
/// starts. A signal without an endpoint gets no provider: no metrics
/// export means the no-op recorder, no traces export means no trace is
/// continued.
pub(crate) fn start(
    export: Option<&OtlpExport>,
    limits: TelemetryLimits,
) -> Result<(Telemetry, Pipeline), TelemetryStartError> {
    let mut pipeline = Pipeline {
        tracers: None,
        meters: None,
        loggers: None,
        client: None,
        deadline: limits.shutdown_deadline,
        flush_deadline: limits.flush_deadline,
        recorder: None,
        observed: Vec::new(),
    };
    let Some(export) = export else {
        return Ok((Telemetry::disabled(), pipeline));
    };
    let client = Arc::new(UreqClient::new(limits.export_timeout));
    let exporters = Exporters {
        export,
        client: &client,
        limits,
    };
    let resource = resource(&export.service_name);
    if let Some(url) = export.endpoints.url(Signal::Traces) {
        let exporter = exporters.configure(SpanExporter::builder().with_http(), url);
        let exporter = exporter.build().map_err(failed(Signal::Traces))?;
        let tracers = traces::provider(exporter, export.sampling, resource.clone(), limits);
        pipeline.tracers = Some(tracers);
    }
    if let Some(url) = export.endpoints.url(Signal::Metrics) {
        let exporter = exporters
            .configure(MetricExporter::builder().with_http(), url)
            // Prometheus ingests cumulative sums only.
            .with_temporality(Temporality::Cumulative);
        let exporter = exporter.build().map_err(failed(Signal::Metrics))?;
        let reader = PeriodicReader::builder(exporter)
            .with_interval(limits.export_interval)
            .build();
        let meters = SdkMeterProvider::builder()
            .with_reader(reader)
            .with_resource(resource.clone())
            .build();
        pipeline.recorder = Some(Arc::new(OtelRecorder::new(&meters.meter(SCOPE))));
        pipeline.meters = Some(meters);
        // Read the same lifetime total as shutdown. The collection's own
        // delivery is still pending and appears only on a later collection.
        let client = Arc::clone(&client);
        pipeline.observe_counter(ObservableCounter::OtlpRequestFailures, move |emit| {
            emit(client.deliveries().failed, &[]);
        });
    }
    if let Some(url) = export.endpoints.url(Signal::Logs) {
        let exporter = exporters.configure(LogExporter::builder().with_http(), url);
        let exporter = exporter.build().map_err(failed(Signal::Logs))?;
        pipeline.loggers = Some(logs::provider(exporter, resource, limits));
    }
    pipeline.client = Some(client);
    Ok((pipeline.telemetry(limits), pipeline))
}

impl Pipeline {
    /// The subscriber layers that feed this pipeline: the tuned span layer
    /// and the log bridge, each when its signal is exported.
    pub(crate) fn layers(&self) -> Vec<BoxedLayer> {
        let mut layers = Vec::new();
        if let Some(tracers) = &self.tracers {
            layers.push(traces::layer(tracers));
        }
        if let Some(loggers) = &self.loggers {
            layers.push(logs::bridge(loggers));
        }
        layers
    }

    /// Where the process's own counters (dropped log lines, suppressed
    /// events) are recorded: the metrics recorder, when metrics are
    /// exported.
    pub(crate) fn counts(&self) -> Option<Arc<dyn Recorder>> {
        self.recorder
            .clone()
            .map(|recorder| -> Arc<dyn Recorder> { recorder })
    }

    /// The API's telemetry over this pipeline's providers.
    fn telemetry(&self, limits: TelemetryLimits) -> Telemetry {
        let telemetry = match &self.recorder {
            Some(recorder) => Telemetry::new(Arc::clone(recorder) as Arc<dyn Recorder>, limits),
            None => Telemetry::disabled(),
        };
        match self.tracers {
            Some(_) => telemetry.with_traces(Arc::new(W3cPropagation::default())),
            None => telemetry,
        }
    }
}

/// What every exporter shares: the flags, the HTTP client and the limits.
struct Exporters<'a> {
    export: &'a OtlpExport,
    client: &'a Arc<UreqClient>,
    limits: TelemetryLimits,
}

impl Exporters<'_> {
    /// `builder` posting protobuf to `url` with the configured headers,
    /// through the shared client, within the export timeout.
    fn configure<B: WithExportConfig + WithHttpConfig>(&self, builder: B, url: String) -> B {
        builder
            .with_protocol(Protocol::HttpBinary)
            .with_endpoint(url)
            .with_timeout(self.limits.export_timeout)
            .with_headers(self.export.headers.to_map())
            .with_shared_http_client(self.client.clone())
    }
}

/// Maps a build failure of `signal`'s exporter.
fn failed(signal: Signal) -> impl FnOnce(ExporterBuildError) -> TelemetryStartError {
    move |source| TelemetryStartError { signal, source }
}

/// The resource every signal is exported under: built empty, not with
/// `builder()`, which reads `OTEL_RESOURCE_ATTRIBUTES` and
/// `OTEL_SERVICE_NAME` itself; `service.instance.id` tells this process
/// from the other replicas of the service.
fn resource(service_name: &str) -> Resource {
    Resource::builder_empty()
        .with_service_name(service_name.to_owned())
        .with_attributes([
            KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
            KeyValue::new("service.instance.id", uuid::Uuid::now_v7().to_string()),
        ])
        .build()
}
