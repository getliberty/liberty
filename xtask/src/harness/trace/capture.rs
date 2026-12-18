//! The in-memory capture: an exporter that keeps the spans of registered
//! traces, the tuned layer that feeds it and the global install.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use anyhow::Context as _;
use opentelemetry::trace::TraceId;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{
    Sampler, SdkTracerProvider, SimpleSpanProcessor, SpanData, SpanExporter,
};
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::{Layer, Registry};

use super::Traceparent;
use super::otlp;
use crate::report::{CaseId, TraceId as ReportTraceId, TraceOutcome};

/// The instrumentation scope of the harness's spans.
const SCOPE: &str = "liberty-harness";

/// The spans of the registered traces.
#[derive(Debug, Default)]
struct Spans {
    by_trace: Mutex<HashMap<TraceId, Vec<SpanData>>>,
    /// Spans that arrived for a trace nobody registered.
    unregistered: AtomicUsize,
}

impl Spans {
    fn lock(&self) -> MutexGuard<'_, HashMap<TraceId, Vec<SpanData>>> {
        // A map of finished spans has no invariant a panic could break.
        self.by_trace.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Keeps the spans of registered traces; the rest are dropped on arrival.
#[derive(Debug)]
struct Exporter(Arc<Spans>);

impl SpanExporter for Exporter {
    fn export(&self, batch: Vec<SpanData>) -> impl Future<Output = OTelSdkResult> + Send {
        let mut spans = self.0.lock();
        for span in batch {
            match spans.get_mut(&span.span_context.trace_id()) {
                Some(kept) => kept.push(span),
                None => {
                    self.0.unregistered.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        std::future::ready(Ok(()))
    }
}

/// Captures the in-process server's spans of the requests the harness
/// registers. Cheap to clone.
#[derive(Clone, Debug)]
pub(crate) struct Capture {
    spans: Arc<Spans>,
    provider: SdkTracerProvider,
}

impl Capture {
    pub(crate) fn new() -> Self {
        let spans = Arc::new(Spans::default());
        let provider = SdkTracerProvider::builder()
            .with_span_processor(SimpleSpanProcessor::new(Exporter(Arc::clone(&spans))))
            // Only a caller's sampled traceparent records: the harness's own.
            // A request without one (another stage's client) costs no span.
            .with_sampler(Sampler::ParentBased(Box::new(Sampler::AlwaysOff)))
            .build();
        Self { spans, provider }
    }

    /// The server's tuned layer (`liberty_otel::span_layer`) over this
    /// capture's provider.
    pub(crate) fn layer<S>(&self) -> impl Layer<S> + use<S>
    where
        S: tracing::Subscriber + for<'span> tracing_subscriber::registry::LookupSpan<'span>,
    {
        liberty_otel::span_layer(&self.provider, SCOPE)
    }

    /// A new trace id for one request, registered: its spans are kept
    /// until [`Self::finish`].
    pub(crate) fn begin(&self) -> Traceparent {
        let traceparent = Traceparent::random();
        self.spans.lock().insert(traceparent.trace(), Vec::new());
        traceparent
    }

    /// Ends `traceparent`'s trace after its case `case` ended, `passed` or
    /// not: a pass drops the spans and returns `None`; a failure returns the
    /// trace, or [`TraceOutcome::NoSpans`] when the server recorded no span
    /// for it. Call it after the server stopped, so every span has ended.
    pub(crate) fn finish(
        &self,
        traceparent: &Traceparent,
        case: &CaseId,
        passed: bool,
    ) -> Option<TraceOutcome> {
        let spans = self.spans.lock().remove(&traceparent.trace());
        if passed {
            return None;
        }
        Some(match spans {
            Some(spans) if !spans.is_empty() => {
                TraceOutcome::Captured(otlp::trace(case, traceparent.trace(), spans))
            }
            Some(_) | None => TraceOutcome::NoSpans {
                trace_id: ReportTraceId::new(traceparent.trace().to_string()),
            },
        })
    }

    /// How many spans reached the exporter for a trace nobody registered.
    #[cfg(test)]
    pub(crate) fn unregistered(&self) -> usize {
        self.spans.unregistered.load(Ordering::Relaxed)
    }

    /// How many spans are kept.
    #[cfg(test)]
    pub(crate) fn kept(&self) -> usize {
        self.spans.lock().values().map(Vec::len).sum()
    }
}

static INSTALLED: OnceLock<Capture> = OnceLock::new();

/// The process's capture, installing it first: the global `tracing`
/// subscriber with the capture layer (and `warn` of the harness's own
/// code on stderr). Safe to call from every stage's server start; fails
/// when another subscriber is already installed.
pub(crate) fn install() -> anyhow::Result<&'static Capture> {
    static INSTALLING: Mutex<()> = Mutex::new(());
    let installing = INSTALLING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(capture) = INSTALLED.get() {
        return Ok(capture);
    }
    let capture = Capture::new();
    let own_warnings = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(Targets::new().with_target("xtask", LevelFilter::WARN));
    tracing::subscriber::set_global_default(
        Registry::default().with(capture.layer()).with(own_warnings),
    )
    .context("installing the harness's trace capture: a tracing subscriber is already set")?;
    let installed = INSTALLED.get_or_init(|| capture);
    drop(installing);
    Ok(installed)
}
