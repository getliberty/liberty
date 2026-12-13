//! [`OtlpEndpoint`]: an OTLP/HTTP URL, either the base URL every signal
//! derives its URL from or one signal's own URL, used as given (OTLP spec,
//! "Endpoint URLs for OTLP/HTTP"). The exporter appends `/v1/{signal}`
//! only when it reads `OTEL_EXPORTER_OTLP_ENDPOINT` itself; a URL passed
//! to it is used as given, so we append.

use url::Url;

/// A telemetry signal, with its OTLP/HTTP path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
pub(crate) enum Signal {
    /// Spans, `v1/traces`.
    Traces,
    /// Metrics, `v1/metrics`.
    Metrics,
    /// Log records, `v1/logs`.
    Logs,
}

impl Signal {
    /// Every signal.
    pub(crate) const ALL: [Self; 3] = [Self::Traces, Self::Metrics, Self::Logs];

    /// The signal's name, as error messages and reports say it.
    pub(crate) fn name(self) -> &'static str {
        self.into()
    }

    /// The path appended to the base URL.
    const fn path(self) -> &'static str {
        match self {
            Self::Traces => "v1/traces",
            Self::Metrics => "v1/metrics",
            Self::Logs => "v1/logs",
        }
    }
}

/// An OTLP/HTTP URL: `http` or `https`, a host, an optional path, and no
/// user info, query or fragment (credentials go in `--otlp-headers`). Logs
/// show its [`origin`](Self::origin) only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OtlpEndpoint(Url);

/// Why a text is not a usable OTLP/HTTP URL. Never holds the text, which may
/// carry credentials.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum EndpointError {
    /// The text does not parse as a URL.
    #[error("not a URL ({0}); write a URL such as http://collector:4318")]
    NotUrl(url::ParseError),
    /// Not `http` or `https` (OTLP/gRPC is not supported).
    #[error("only http and https are supported (OTLP over HTTP); gRPC is not")]
    Scheme,
    /// A user name or password in the URL.
    #[error("credentials in the URL are refused; pass them as a header in --otlp-headers")]
    Credentials,
    /// A query string or fragment, which the signal path cannot follow.
    #[error("an OTLP URL takes no query string or fragment")]
    QueryOrFragment,
}

impl OtlpEndpoint {
    /// Checks `text` as an OTLP/HTTP URL.
    pub(crate) fn parse(text: &str) -> Result<Self, EndpointError> {
        let url = Url::parse(text).map_err(EndpointError::NotUrl)?;
        if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
            return Err(EndpointError::Scheme);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(EndpointError::Credentials);
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(EndpointError::QueryOrFragment);
        }
        Ok(Self(url))
    }

    /// The URL `signal` is posted to: the base path, one `/`, the signal's
    /// path (`http://c:4318/` → `http://c:4318/v1/metrics`).
    pub(crate) fn signal(&self, signal: Signal) -> String {
        self.append(signal.path()).into()
    }

    /// Append a fixed API path while retaining any gateway prefix.
    pub(super) fn append(&self, suffix: &str) -> Url {
        let mut url = self.0.clone();
        let path = format!("{}/{suffix}", url.path().trim_end_matches('/'));
        url.set_path(&path);
        url
    }

    /// The URL itself: a signal's own endpoint, posted to as given.
    pub(crate) fn as_given(&self) -> String {
        self.0.as_str().to_owned()
    }

    /// Scheme, host and port (`https://gateway.example:4318`; a default
    /// port is left out): what a log line shows. The path is left out, as
    /// some gateways put a tenant or token in it.
    pub(crate) fn origin(&self) -> String {
        self.0.origin().ascii_serialization()
    }
}

/// Where each signal is exported: to its own URL, as given, else to the
/// base URL plus its path. A signal with neither is not exported.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OtlpEndpoints {
    /// `--otlp-endpoint`.
    pub(crate) base: Option<OtlpEndpoint>,
    /// `--otlp-traces-endpoint`.
    pub(crate) traces: Option<OtlpEndpoint>,
    /// `--otlp-metrics-endpoint`.
    pub(crate) metrics: Option<OtlpEndpoint>,
    /// `--otlp-logs-endpoint`.
    pub(crate) logs: Option<OtlpEndpoint>,
}

impl OtlpEndpoints {
    /// Whether no signal is exported.
    pub(crate) fn is_empty(&self) -> bool {
        Signal::ALL
            .iter()
            .all(|signal| self.target(*signal).is_none())
    }

    /// The URL `signal` is posted to, if it is exported.
    pub(crate) fn url(&self, signal: Signal) -> Option<String> {
        match self.own(signal) {
            Some(own) => Some(own.as_given()),
            None => self.base.as_ref().map(|base| base.signal(signal)),
        }
    }

    /// The origin `signal` is posted to, for a log line.
    pub(crate) fn origin(&self, signal: Signal) -> Option<String> {
        self.target(signal).map(OtlpEndpoint::origin)
    }

    fn target(&self, signal: Signal) -> Option<&OtlpEndpoint> {
        self.own(signal).or(self.base.as_ref())
    }

    const fn own(&self, signal: Signal) -> Option<&OtlpEndpoint> {
        match signal {
            Signal::Traces => self.traces.as_ref(),
            Signal::Metrics => self.metrics.as_ref(),
            Signal::Logs => self.logs.as_ref(),
        }
    }
}
