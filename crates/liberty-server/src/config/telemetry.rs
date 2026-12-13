//! The OTLP export flags. Each honours its standard OpenTelemetry variable
//! (owner-approved amendment to the `LIBERTY_*` rule), so every
//! OpenTelemetry guide works unchanged. A signal is exported when it has
//! an endpoint, its own or the base one; none: no export, no exporter
//! thread.
//!
//! **Security (human review):** endpoints and headers may carry secrets.
//! clap echoes a value it fails to parse and prints environment values in
//! `--help`, so they arrive as [`SecretText`] (never parsed by clap,
//! `hide_env_values`, `Debug` redacted) and are checked here, with errors
//! that name the flag and an entry's position but never its text. The SDK
//! reads further variables on its own, past these checks; each set one is
//! refused ([`UNHONOURED`]). It also re-reads `OTEL_EXPORTER_OTLP_HEADERS`
//! and sends those headers too, so a `--otlp-headers` flag that differs
//! from a set variable is refused.
//! - `query`: the Console’s optional Prometheus-compatible history source.

mod endpoint;
mod headers;
mod query;
mod sampler;
#[cfg(test)]
mod tests;
mod unhonoured;

use std::convert::Infallible;
use std::ffi::OsString;
use std::fmt;
use std::str::FromStr;

use clap::Args;

pub(crate) use endpoint::{EndpointError, OtlpEndpoint, OtlpEndpoints, Signal};
pub(crate) use headers::{HeadersError, OtlpHeaders};
pub(crate) use query::{HistoryFlags, HistorySource};
use sampler::{ArgWithoutRatio, SampleRatio, SamplerName};
pub(crate) use sampler::{RemoteSampled, RootSampling, TraceSampling};
use unhonoured::{UNHONOURED, Unhonoured};

const DEFAULT_SERVICE: &str = "liberty";
const SERVICE_VAR: &str = "OTEL_SERVICE_NAME";

/// The variable of `--otlp-endpoint`.
const ENDPOINT_VAR: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";
/// The variable of `--otlp-traces-endpoint`.
const TRACES_ENDPOINT_VAR: &str = "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT";
/// The variable of `--otlp-metrics-endpoint`.
const METRICS_ENDPOINT_VAR: &str = "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT";
/// The variable of `--otlp-logs-endpoint`.
const LOGS_ENDPOINT_VAR: &str = "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT";
/// The variable of `--otlp-headers`.
const HEADERS_VAR: &str = "OTEL_EXPORTER_OTLP_HEADERS";

/// The shared OTLP flags of `serve`, `console` and `import`.
#[derive(Debug, Clone, PartialEq, Args)]
pub(crate) struct TelemetryFlags {
    /// OTLP/HTTP base URL (`http://collector:4318`); `/v1/<signal>` is
    /// appended. Unset, with no signal endpoint either: no telemetry is
    /// exported.
    #[arg(long, env = ENDPOINT_VAR, hide_env_values = true)]
    otlp_endpoint: Option<SecretText>,
    /// The URL spans are posted to, used as given (overrides
    /// `--otlp-endpoint` for traces).
    #[arg(long, env = TRACES_ENDPOINT_VAR, hide_env_values = true)]
    otlp_traces_endpoint: Option<SecretText>,
    /// The URL metrics are posted to, used as given (overrides
    /// `--otlp-endpoint` for metrics).
    #[arg(long, env = METRICS_ENDPOINT_VAR, hide_env_values = true)]
    otlp_metrics_endpoint: Option<SecretText>,
    /// The URL log records are posted to, used as given (overrides
    /// `--otlp-endpoint` for logs).
    #[arg(long, env = LOGS_ENDPOINT_VAR, hide_env_values = true)]
    otlp_logs_endpoint: Option<SecretText>,
    /// Headers every export sends, `key=value,…` with percent-encoded
    /// values (an API key). Set it in the environment: a flag's value is
    /// visible to every local user (`ps`). Never printed.
    #[arg(long, env = HEADERS_VAR, hide_env_values = true)]
    otlp_headers: Option<SecretText>,
    /// The `service.name` telemetry is exported under.
    #[arg(long, env = SERVICE_VAR, default_value = DEFAULT_SERVICE)]
    service_name: String,
    /// Which traces are exported (OpenTelemetry sampler names).
    #[arg(
        long,
        env = "OTEL_TRACES_SAMPLER",
        default_value = "parentbased_traceidratio"
    )]
    traces_sampler: SamplerName,
    /// The ratio of the `traceidratio` samplers, from 0 to 1 (default
    /// 0.05).
    #[arg(long, env = "OTEL_TRACES_SAMPLER_ARG")]
    traces_sampler_arg: Option<SampleRatio>,
    /// What a caller's sampled `traceparent` decides: `capped` samples
    /// such a trace at the root ratio, `honoured` always (only behind a
    /// gateway that sets the flag itself).
    #[arg(long, env = "LIBERTY_TRACES_REMOTE_SAMPLED", default_value = "capped")]
    traces_remote_sampled: RemoteSampled,
}

/// Where telemetry goes: the checked flags.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OtlpExport {
    /// Where each signal is posted.
    pub(crate) endpoints: OtlpEndpoints,
    /// Headers every export sends.
    pub(crate) headers: OtlpHeaders,
    /// The `service.name` resource attribute.
    pub(crate) service_name: String,
    /// Which traces are exported.
    pub(crate) sampling: TraceSampling,
}

/// Why the telemetry flags are unusable; names the variable to fix, never
/// a secret value.
#[derive(Debug, thiserror::Error)]
pub(crate) enum TelemetryConfigError {
    /// An endpoint flag is not a usable URL.
    #[error("{variable} ({flag}): {source}")]
    Endpoint {
        /// The variable.
        variable: &'static str,
        /// The flag.
        flag: &'static str,
        /// Why.
        source: EndpointError,
    },
    /// `--otlp-headers` has an unusable entry.
    #[error("{HEADERS_VAR} (--otlp-headers): {0}")]
    Headers(HeadersError),
    /// Headers are set but no endpoint, so nothing would send them.
    #[error("{HEADERS_VAR} is set but no endpoint is: set {ENDPOINT_VAR}, or unset the headers")]
    HeadersWithoutEndpoint,
    /// A variable the SDK reads that we do not honour.
    #[error("{} is set, but Liberty does not honour it: {}", .0.variable, .0.instead)]
    Unhonoured(Unhonoured),
    /// `--otlp-headers` given on the command line while the variable holds
    /// other headers, which the exporter would send as well.
    #[error(
        "--otlp-headers differs from {HEADERS_VAR}, and the exporter would send both: \
         unset the variable or drop the flag"
    )]
    HeadersShadowed,
    /// `OTEL_SERVICE_NAME` is empty.
    #[error("OTEL_SERVICE_NAME (--service-name) is empty")]
    EmptyServiceName,
    /// A sampler argument the sampler does not read.
    #[error(transparent)]
    Sampler(ArgWithoutRatio),
}

impl TelemetryFlags {
    /// Resolve once before the command creates its first resource.
    pub(crate) fn configured(&self) -> Result<Option<OtlpExport>, TelemetryConfigError> {
        self.export(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
    }

    /// The export these flags describe (`None`: telemetry off), where
    /// `env(name)` is an environment variable's value when it is set and
    /// not empty (injected, so tests never see the shell's variables).
    pub(crate) fn export(
        &self,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Option<OtlpExport>, TelemetryConfigError> {
        if let Some(refused) = UNHONOURED.iter().find(|row| env(row.variable).is_some()) {
            return Err(TelemetryConfigError::Unhonoured(*refused));
        }
        // clap prefers the flag to the variable, so a difference means the
        // flag was given; the exporter would still send the variable's.
        if let (Some(flag), Some(variable)) = (&self.otlp_headers, env(HEADERS_VAR))
            && variable != flag.0.as_str()
        {
            return Err(TelemetryConfigError::HeadersShadowed);
        }
        let endpoints = self.endpoints()?;
        if endpoints.is_empty() {
            return match self.otlp_headers {
                Some(_) => Err(TelemetryConfigError::HeadersWithoutEndpoint),
                None => Ok(None),
            };
        }
        if self.service_name.is_empty() {
            return Err(TelemetryConfigError::EmptyServiceName);
        }
        let headers = OtlpHeaders::parse(self.otlp_headers.as_ref().map_or("", |text| &text.0))
            .map_err(TelemetryConfigError::Headers)?;
        let sampling = TraceSampling::new(self.traces_sampler, self.traces_sampler_arg)
            .map_err(TelemetryConfigError::Sampler)?
            .with_remote_sampled(self.traces_remote_sampled);
        Ok(Some(OtlpExport {
            endpoints,
            headers,
            service_name: self.service_name.clone(),
            sampling,
        }))
    }

    /// The four endpoint flags, each checked as a URL.
    fn endpoints(&self) -> Result<OtlpEndpoints, TelemetryConfigError> {
        let parse = |text: &Option<SecretText>, flag, variable| {
            text.as_ref()
                .map(|text| OtlpEndpoint::parse(&text.0))
                .transpose()
                .map_err(|source| TelemetryConfigError::Endpoint {
                    variable,
                    flag,
                    source,
                })
        };
        Ok(OtlpEndpoints {
            base: parse(&self.otlp_endpoint, "--otlp-endpoint", ENDPOINT_VAR)?,
            traces: parse(
                &self.otlp_traces_endpoint,
                "--otlp-traces-endpoint",
                TRACES_ENDPOINT_VAR,
            )?,
            metrics: parse(
                &self.otlp_metrics_endpoint,
                "--otlp-metrics-endpoint",
                METRICS_ENDPOINT_VAR,
            )?,
            logs: parse(
                &self.otlp_logs_endpoint,
                "--otlp-logs-endpoint",
                LOGS_ENDPOINT_VAR,
            )?,
        })
    }
}

/// Flag text that may hold a secret: clap stores it unparsed (so a parse
/// error never echoes it) and `Debug` prints `[redacted]`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SecretText(String);

impl FromStr for SecretText {
    type Err = Infallible;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(Self(text.to_owned()))
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}
