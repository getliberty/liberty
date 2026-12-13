//! [`TraceSampling`]: which traces are exported, from `--traces-sampler`
//! (`OTEL_TRACES_SAMPLER`) and `--traces-sampler-arg`
//! (`OTEL_TRACES_SAMPLER_ARG`), with the OpenTelemetry names, so every
//! OpenTelemetry guide works unchanged. The SDK falls back to sampling
//! every trace when it cannot read either; we refuse instead, naming the
//! variable.
//!
//! A caller's sampled flag is capped by default ([`RemoteSampled`]).
//!
//! The ratio bounds export volume, not CPU: a span costs about the same
//! sampled or not.

use std::str::FromStr;

use clap::ValueEnum;

/// The ratio of root traces sampled when `--traces-sampler-arg` is unset
/// (plan 2026-12-04-observability Q4).
const DEFAULT_RATIO: f64 = 0.05;

/// `--traces-sampler`: the OpenTelemetry sampler names this SDK
/// implements (`jaeger_remote` and `xray` it does not).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum SamplerName {
    /// Every trace.
    #[value(name = "always_on")]
    AlwaysOn,
    /// No trace.
    #[value(name = "always_off")]
    AlwaysOff,
    /// A ratio of traces, by trace id.
    #[value(name = "traceidratio")]
    TraceIdRatio,
    /// The caller's decision; every root trace.
    #[value(name = "parentbased_always_on")]
    ParentBasedAlwaysOn,
    /// The caller's decision; no root trace.
    #[value(name = "parentbased_always_off")]
    ParentBasedAlwaysOff,
    /// The caller's decision; a ratio of root traces.
    #[value(name = "parentbased_traceidratio")]
    ParentBasedTraceIdRatio,
}

/// A sampling probability in `[0, 1]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SampleRatio(f64);

impl SampleRatio {
    /// The probability.
    pub(crate) const fn get(self) -> f64 {
        self.0
    }
}

/// Why `--traces-sampler-arg` is not a probability.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum RatioError {
    /// Not a number.
    #[error("not a number ({0}); a sampling ratio is a number from 0 to 1, such as 0.05")]
    NotNumber(std::num::ParseFloatError),
    /// Below 0, above 1, or NaN.
    #[error("a sampling ratio is a number from 0 to 1, such as 0.05")]
    OutOfRange,
}

impl FromStr for SampleRatio {
    type Err = RatioError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let ratio: f64 = text.trim().parse().map_err(RatioError::NotNumber)?;
        if (0.0..=1.0).contains(&ratio) {
            Ok(Self(ratio))
        } else {
            Err(RatioError::OutOfRange)
        }
    }
}

/// How a root span (no sampled or unsampled caller) is decided.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RootSampling {
    /// Always sampled.
    Always,
    /// Never sampled.
    Never,
    /// Sampled with this probability, by trace id.
    Ratio(SampleRatio),
}

/// What a caller's sampled `traceparent` decides (`--traces-remote-sampled`).
/// The caller's trace is joined either way (same trace id, the caller's
/// span as parent); only the export decision differs. Any client can send
/// the flag, so honouring it lets anyone force every request into the
/// export queue, crowding out the operator's own sample: the default caps
/// it, as Envoy caps `client_sampling` by its overall sampling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum RemoteSampled {
    /// Sampled like a root span (at the root ratio, by trace id, so
    /// services with the same ratio agree).
    Capped,
    /// Always sampled: for a server behind a gateway that sets the flag.
    Honoured,
}

/// The checked sampler: how root spans are decided, whether a caller's
/// `traceparent` decision is followed instead, and how far a caller's
/// sampled flag is trusted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TraceSampling {
    /// The decision for a root span.
    pub(crate) root: RootSampling,
    /// Whether a span with a parent follows the parent's decision.
    pub(crate) parent_based: bool,
    /// What a remote sampled parent decides, when `parent_based`.
    pub(crate) remote_sampled: RemoteSampled,
}

/// `--traces-sampler-arg` given to a sampler that takes none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "OTEL_TRACES_SAMPLER_ARG (--traces-sampler-arg) is set, but only the traceidratio samplers \
     read it: unset it, or choose one of them"
)]
pub(crate) struct ArgWithoutRatio;

impl TraceSampling {
    /// The sampling `name` and `arg` describe; a ratio sampler without an
    /// arg samples [`DEFAULT_RATIO`].
    pub(crate) fn new(
        name: SamplerName,
        arg: Option<SampleRatio>,
    ) -> Result<Self, ArgWithoutRatio> {
        use SamplerName::{
            AlwaysOff, AlwaysOn, ParentBasedAlwaysOff, ParentBasedAlwaysOn,
            ParentBasedTraceIdRatio, TraceIdRatio,
        };
        let ratio = RootSampling::Ratio(arg.unwrap_or(SampleRatio(DEFAULT_RATIO)));
        let (root, parent_based) = match name {
            AlwaysOn => (RootSampling::Always, false),
            AlwaysOff => (RootSampling::Never, false),
            TraceIdRatio => (ratio, false),
            ParentBasedAlwaysOn => (RootSampling::Always, true),
            ParentBasedAlwaysOff => (RootSampling::Never, true),
            ParentBasedTraceIdRatio => (ratio, true),
        };
        if arg.is_some() && !matches!(root, RootSampling::Ratio(_)) {
            return Err(ArgWithoutRatio);
        }
        Ok(Self {
            root,
            parent_based,
            remote_sampled: RemoteSampled::Capped,
        })
    }

    /// This sampling with a caller's sampled flag decided by `remote`.
    #[must_use]
    pub(crate) const fn with_remote_sampled(self, remote: RemoteSampled) -> Self {
        Self {
            remote_sampled: remote,
            ..self
        }
    }
}
