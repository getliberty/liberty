//! The tuned span layer (plan decision OBS-D1; spike §4: about 0.7 us per
//! span, sampled or not, against 0.9-2.4 us untuned).

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing::Metadata;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::registry::LookupSpan;

/// Whether `metadata` is a Liberty call site (target `liberty*`), whose
/// fields the attribute allowlist governs.
pub fn is_ours(metadata: &Metadata<'_>) -> bool {
    metadata.target().starts_with("liberty")
}

/// The tuned layer turning Liberty's `tracing` spans into spans of
/// `provider`'s tracer named `scope`: no source location, thread or
/// target attributes, no busy/idle timers, no event copied into a span
/// event (a per-layer filter passes spans only), and no error field
/// turned into `exception.*`.
pub fn span_layer<S>(provider: &SdkTracerProvider, scope: &'static str) -> impl Layer<S> + use<S>
where
    S: tracing::Subscriber + for<'span> LookupSpan<'span>,
{
    tracing_opentelemetry::layer()
        .with_tracer(provider.tracer(scope))
        .with_location(false)
        .with_threads(false)
        .with_target(false)
        .with_tracked_inactivity(false)
        .with_error_fields_to_exceptions(false)
        .with_filter(filter_fn(|metadata| {
            metadata.is_span() && is_ours(metadata)
        }))
}
