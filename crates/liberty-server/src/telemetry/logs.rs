//! Log lines and log records: the one `tracing` subscriber of the process
//! ([`Logging`]), its stdout format (`--log-format`), its filter
//! (`RUST_LOG`), and, when logs are exported, the bridge that turns events
//! into OpenTelemetry log records, keeping only allowlisted attributes
//! (`allowlist`).
//!
//! Both export layers (the bridge here, the span layer in `traces`) take
//! Liberty's own call sites only ([`is_ours`]): a library's fields are not
//! ours to allowlist (sqlx's statement log carries SQL text), and the SDK's
//! own export warnings would otherwise be exported through the exporter
//! that reports them, a feedback loop (spike §3). Stdout keeps library
//! warnings, where an export failure must stay visible.

use std::ffi::OsString;
use std::io::IsTerminal as _;
use std::sync::Arc;

use clap::ValueEnum;
use liberty_api::telemetry::Recorder;
use liberty_core::TelemetryLimits;
use liberty_otel::is_ours;
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_otlp::LogExporter;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::logs::{BatchConfigBuilder, BatchLogProcessor, SdkLoggerProvider};
use tracing::Subscriber;
use tracing_subscriber::filter::{EnvFilter, LevelFilter, Targets, filter_fn};
use tracing_subscriber::fmt::{self, MakeWriter};
use tracing_subscriber::layer::{Layered, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::{SubscriberInitExt as _, TryInitError};
use tracing_subscriber::{Layer, Registry};

mod allowlist;
mod log_line;
mod stdout;
mod warn_limit;

use allowlist::Allowlisted;
use log_line::WithTraceIds;
pub(crate) use stdout::LogGuard;
use stdout::Stdout;
pub(super) use warn_limit::WarnLimit;

/// The filter when `RUST_LOG` is unset: Liberty's own events from `info`,
/// everyone else's (libraries, the OpenTelemetry SDK) from `warn`. The one
/// statement of it; `--log-format`'s help prints it.
pub(crate) const DEFAULT_FILTER: &str = "warn,liberty=info";

/// How stdout log lines are written (`--log-format`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum LogFormat {
    /// For people: one line per event, colored on a terminal.
    Text,
    /// For log pipelines: one JSON object per line.
    Json,
}

/// The subscriber every layer sits on: the registry under the filter.
pub(crate) type Filtered = Layered<EnvFilter, Registry>;

/// A layer over [`Filtered`]: stdout, or an export layer.
pub(crate) type BoxedLayer = Box<dyn Layer<Filtered> + Send + Sync>;

/// `RUST_LOG` is not a filter.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LogFilterError {
    /// Not UTF-8.
    #[error("RUST_LOG is not UTF-8")]
    NotUnicode,
    /// A directive that does not parse.
    #[error("RUST_LOG is not a log filter ({0}); write directives such as `info,liberty=debug`")]
    Invalid(#[from] tracing_subscriber::filter::ParseError),
}

/// The process's logging: the stdout format and the filter every layer
/// shares.
#[derive(Debug)]
pub(crate) struct Logging {
    format: LogFormat,
    filter: EnvFilter,
}

impl Logging {
    /// Logging in `format`, filtered by `rust_log` (`RUST_LOG`, when set
    /// and not empty), else by [`DEFAULT_FILTER`].
    pub(crate) fn new(
        format: LogFormat,
        rust_log: Option<OsString>,
    ) -> Result<Self, LogFilterError> {
        let filter = match rust_log {
            None => EnvFilter::new(DEFAULT_FILTER),
            Some(text) => {
                let text = text.to_str().ok_or(LogFilterError::NotUnicode)?;
                EnvFilter::builder().parse(text)?
            }
        };
        Ok(Self { format, filter })
    }

    /// Installs the subscriber for the process: lines on a non-blocking,
    /// lossy stdout, plus the `exporting` layers (spans, log records; none
    /// without export), under the `warn` rate limit; dropped lines and
    /// suppressed events are counted into `counts`. Hold the guard until
    /// the process ends.
    pub(crate) fn install(
        self,
        exporting: Vec<BoxedLayer>,
        counts: Option<Arc<dyn Recorder>>,
        limits: TelemetryLimits,
    ) -> Result<LogGuard, TryInitError> {
        let ansi = std::io::stdout().is_terminal();
        let (stdout, guard) = Stdout::new(limits, counts.clone());
        let limit = WarnLimit::new(limits, counts);
        self.subscriber(exporting, limit, stdout, ansi).try_init()?;
        Ok(guard)
    }

    /// Installs a subscriber that writes its lines to stderr, blocking,
    /// without export: for a command whose stdout is its output (`token
    /// create` prints exactly the token there).
    pub(crate) fn install_on_stderr(self, limits: TelemetryLimits) -> Result<(), TryInitError> {
        self.stderr_subscriber(limits, Vec::new()).try_init()
    }

    /// Keep diagnostic logs local. Only this command's reporting module can
    /// export a span or event, even under a verbose `RUST_LOG`.
    pub(crate) fn install_reporting(
        self,
        limits: TelemetryLimits,
        exporting: Vec<BoxedLayer>,
        target: &'static str,
    ) -> Result<(), TryInitError> {
        let layers = exporting
            .into_iter()
            .map(|layer| {
                layer
                    .with_filter(filter_fn(move |meta| meta.target() == target))
                    .boxed()
            })
            .collect();
        self.stderr_subscriber(limits, layers).try_init()
    }

    /// Logging for a process serving MCP: stderr (stdout carries the
    /// protocol), with `rmcp` held at [`liberty_mcp::RMCP_LOG_CEILING`]
    /// whatever `RUST_LOG` says ([`mcp_ceiling`]). The adapter reports
    /// failures.
    pub(crate) fn install_mcp(self, limits: TelemetryLimits) -> Result<(), McpLoggingError> {
        let ceiling = mcp_ceiling()?;
        self.stderr_subscriber(limits, Vec::new())
            .with(ceiling)
            .try_init()?;
        Ok(())
    }

    fn stderr_subscriber(
        self,
        limits: TelemetryLimits,
        exporting: Vec<BoxedLayer>,
    ) -> impl Subscriber + Send + Sync {
        let ansi = std::io::stderr().is_terminal();
        let limit = WarnLimit::new(limits, None);
        self.subscriber(exporting, limit, std::io::stderr, ansi)
    }

    /// The subscriber [`install`](Self::install) installs, writing lines
    /// to `writer`.
    pub(super) fn subscriber<W>(
        self,
        exporting: Vec<BoxedLayer>,
        limit: WarnLimit,
        writer: W,
        ansi: bool,
    ) -> impl Subscriber + Send + Sync + for<'span> LookupSpan<'span>
    where
        W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
    {
        let lines: BoxedLayer = match self.format {
            LogFormat::Text => fmt::layer()
                .event_format(WithTraceIds::new(
                    fmt::format().with_ansi(ansi),
                    LogFormat::Text,
                ))
                .with_ansi(ansi)
                .with_writer(writer)
                .boxed(),
            LogFormat::Json => fmt::layer()
                .json()
                .event_format(WithTraceIds::new(fmt::format().json(), LogFormat::Json))
                .with_writer(writer)
                .boxed(),
        };
        // The limit first: the layers are asked in order whether an event
        // is enabled, and a suppressed one reaches none of them.
        let mut layers: Vec<BoxedLayer> = Vec::with_capacity(exporting.len() + 2);
        layers.push(Box::new(limit));
        layers.extend(exporting);
        layers.push(lines);
        tracing_subscriber::registry()
            .with(self.filter)
            .with(layers)
    }
}

/// The logging of a process serving MCP cannot be installed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum McpLoggingError {
    /// [`liberty_mcp::RMCP_LOG_CEILING`] is not a filter directive.
    #[error("liberty_mcp::RMCP_LOG_CEILING is not a log filter directive ({0})")]
    Ceiling(#[from] tracing_subscriber::filter::ParseError),
    /// A subscriber is already installed.
    #[error(transparent)]
    Install(#[from] TryInitError),
}

/// The filter beside the `EnvFilter` of a process serving MCP: `rmcp` at
/// [`liberty_mcp::RMCP_LOG_CEILING`], every other target let through to
/// the `EnvFilter` (`RUST_LOG`). An event passes only when both enable it,
/// so no `RUST_LOG` raises `rmcp` above the ceiling: rmcp logs tool
/// arguments and results at `debug` and `trace`, and peer text at `info`
/// (security: human review).
pub(super) fn mcp_ceiling() -> Result<Targets, tracing_subscriber::filter::ParseError> {
    Ok(liberty_mcp::RMCP_LOG_CEILING
        .parse::<Targets>()?
        .with_default(LevelFilter::TRACE))
}

/// The logger provider: batches of log records to `exporter`.
pub(super) fn provider(
    exporter: LogExporter,
    resource: Resource,
    limits: TelemetryLimits,
) -> SdkLoggerProvider {
    let batch = BatchConfigBuilder::default()
        .with_max_queue_size(limits.export_queue)
        .with_max_export_batch_size(limits.export_batch)
        .with_scheduled_delay(limits.export_delay)
        .build();
    let processor = BatchLogProcessor::builder(exporter)
        .with_batch_config(batch)
        .build();
    SdkLoggerProvider::builder()
        .with_log_processor(processor)
        .with_resource(resource)
        .build()
}

/// The bridge from Liberty's own events to log records of `provider`,
/// each carrying only the event's allowlisted fields ([`Allowlisted`]).
pub(super) fn bridge(provider: &SdkLoggerProvider) -> BoxedLayer {
    OpenTelemetryTracingBridge::new(&Allowlisted(provider.clone()))
        .with_filter(filter_fn(|metadata| {
            metadata.is_event() && is_ours(metadata)
        }))
        .boxed()
}
