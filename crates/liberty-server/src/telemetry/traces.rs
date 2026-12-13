//! Spans: the tracer provider, the tuned `tracing-opentelemetry` layer and
//! W3C trace-context propagation for the API's [`Propagation`] port.
//!
//! The layer and the propagation are `liberty-otel`'s (plan decision
//! OBS-D1: tuned, Liberty's own spans only), shared with xtask's harness;
//! what a span exports is what our call site wrote, which the allowlist
//! governs (`liberty_core::telemetry::AttributeKey`).

use liberty_core::TelemetryLimits;
use opentelemetry::trace::{Link, SpanKind, TraceContextExt as _, TraceId};
use opentelemetry::{Context, KeyValue};
use opentelemetry_otlp::SpanExporter;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::{
    BatchConfigBuilder, BatchSpanProcessor, Sampler, SamplingResult, SdkTracerProvider,
    ShouldSample, SpanLimits,
};
use tracing_subscriber::Layer;

use super::logs::BoxedLayer;
use super::pipeline::SCOPE;
use crate::config::{RemoteSampled, RootSampling, TraceSampling};

/// The tracer provider: batches of spans to `exporter`, sampled as
/// `sampling` says. Span limits are the OpenTelemetry defaults, set here
/// so no variable changes them.
pub(super) fn provider(
    exporter: SpanExporter,
    sampling: TraceSampling,
    resource: Resource,
    limits: TelemetryLimits,
) -> SdkTracerProvider {
    let batch = BatchConfigBuilder::default()
        .with_max_queue_size(limits.export_queue)
        .with_max_export_batch_size(limits.export_batch)
        .with_scheduled_delay(limits.export_delay)
        .build();
    let processor = BatchSpanProcessor::builder(exporter)
        .with_batch_config(batch)
        .build();
    SdkTracerProvider::builder()
        .with_span_processor(processor)
        .with_sampler(sampler(sampling))
        .with_span_limits(SpanLimits::default())
        .with_resource(resource)
        .build()
}

/// The sampler `sampling` describes: the SDK's, plus the cap on a
/// caller's sampled flag ([`RemoteSampled::Capped`]).
pub(super) fn sampler(sampling: TraceSampling) -> CappedRemote {
    let root = match sampling.root {
        RootSampling::Always => Sampler::AlwaysOn,
        RootSampling::Never => Sampler::AlwaysOff,
        RootSampling::Ratio(ratio) => Sampler::TraceIdRatioBased(ratio.get()),
    };
    let remote_sampled = match (sampling.parent_based, sampling.remote_sampled) {
        (true, RemoteSampled::Capped) => Some(root.clone()),
        (true, RemoteSampled::Honoured) | (false, _) => None,
    };
    let sdk = if sampling.parent_based {
        Sampler::ParentBased(Box::new(root))
    } else {
        root
    };
    CappedRemote {
        sdk,
        remote_sampled,
    }
}

/// The SDK's sampler, except that a span whose parent is remote and
/// sampled is decided by `remote_sampled` (the root sampler) when set: the
/// caller's trace is still joined (same trace id, the caller's span as
/// parent), but its flag cannot force an export. `O(1)` per span.
#[derive(Debug, Clone)]
pub(super) struct CappedRemote {
    /// The SDK's decision.
    sdk: Sampler,
    /// The decision for a remote sampled parent, when capped.
    remote_sampled: Option<Sampler>,
}

impl ShouldSample for CappedRemote {
    fn should_sample(
        &self,
        parent: Option<&Context>,
        trace_id: TraceId,
        name: &str,
        kind: &SpanKind,
        attributes: &[KeyValue],
        links: &[Link],
    ) -> SamplingResult {
        let decide = match &self.remote_sampled {
            Some(capped) if is_remote_sampled(parent) => capped,
            Some(_) | None => &self.sdk,
        };
        decide.should_sample(parent, trace_id, name, kind, attributes, links)
    }
}

/// Whether `parent` holds a caller's span (from `traceparent`) that the
/// caller sampled.
fn is_remote_sampled(parent: Option<&Context>) -> bool {
    parent
        .filter(|parent| parent.has_active_span())
        .is_some_and(|parent| {
            let caller = parent.span();
            let caller = caller.span_context();
            caller.is_remote() && caller.is_sampled()
        })
}

/// The tuned layer turning `tracing` spans into OpenTelemetry spans of
/// `provider` (`liberty_otel::span_layer`: what is tuned off, and why).
pub(super) fn layer(provider: &SdkTracerProvider) -> BoxedLayer {
    liberty_otel::span_layer(provider, SCOPE).boxed()
}

pub(crate) use liberty_otel::W3cPropagation;
