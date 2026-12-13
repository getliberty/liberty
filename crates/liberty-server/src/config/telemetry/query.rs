//! Console history endpoints. Human review: trust boundary and bearer handling.

use anyhow::{Context as _, ensure};
use clap::Args;
use http::HeaderValue;
use url::{Host, Url};
use zeroize::Zeroizing;

use super::{EndpointError, OtlpEndpoint, SecretText, TelemetryFlags};

const TOKEN: &str = "LIBERTY_METRICS_QUERY_TOKEN";

#[derive(Debug, Args)]
pub(crate) struct HistoryFlags {
    /// Prometheus base URL. Requires HTTPS except on loopback. Set
    /// `LIBERTY_METRICS_QUERY_TOKEN` in the environment for bearer authentication.
    #[arg(long, env = "LIBERTY_METRICS_QUERY_URL", hide_env_values = true)]
    metrics_query_url: Option<SecretText>,
    /// Prometheus job label. Defaults to the exported service name.
    #[arg(long, env = "LIBERTY_METRICS_JOB")]
    metrics_job: Option<String>,
}

pub(crate) struct HistorySource {
    pub(crate) endpoint: Url,
    pub(crate) job: String,
    pub(crate) authorization: Option<HeaderValue>,
}

impl HistoryFlags {
    /// A bearer never passes through clap, process arguments, or Debug.
    pub(crate) fn configured(
        self,
        telemetry: TelemetryFlags,
    ) -> anyhow::Result<Option<HistorySource>> {
        let token = match std::env::var(TOKEN) {
            Ok(value) => Some(Zeroizing::new(value)),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("{TOKEN} must be UTF-8"),
        };
        let Some(url) = self.metrics_query_url else {
            ensure!(token.is_none(), "{TOKEN} requires --metrics-query-url");
            return Ok(None);
        };
        let job = self.metrics_job.unwrap_or(telemetry.service_name);
        ensure!(!job.trim().is_empty(), "--metrics-job must not be empty");
        Ok(Some(HistorySource {
            endpoint: endpoint(&url.0)?,
            job,
            authorization: token.as_ref().map(|value| bearer(value)).transpose()?,
        }))
    }
}

fn endpoint(text: &str) -> anyhow::Result<Url> {
    let parsed = OtlpEndpoint::parse(text).map_err(|err| match err {
        EndpointError::NotUrl(parse) => anyhow::anyhow!(
            "--metrics-query-url is not a valid URL ({parse}); write a base URL such as https://prometheus.example"
        ),
        EndpointError::Scheme => {
            anyhow::anyhow!("--metrics-query-url only supports http (loopback only) and https")
        }
        EndpointError::Credentials => anyhow::anyhow!(
            "credentials in --metrics-query-url are refused; set {TOKEN} in the environment"
        ),
        EndpointError::QueryOrFragment => {
            anyhow::anyhow!("--metrics-query-url takes no query string or fragment")
        }
    })?;
    let mut url = parsed.append("api/v1/query_range");
    if url.scheme() == "http" {
        match url.host() {
            Some(Host::Ipv4(ip)) if ip.is_loopback() => {}
            Some(Host::Ipv6(ip)) if ip.is_loopback() => {}
            // Pin localhost so a resolver can never send plaintext credentials off-host.
            Some(Host::Domain("localhost")) => url.set_host(Some("127.0.0.1"))?,
            _ => anyhow::bail!("--metrics-query-url requires HTTPS outside loopback"),
        }
    }
    Ok(url)
}

fn bearer(token: &str) -> anyhow::Result<HeaderValue> {
    ensure!(
        !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic()),
        "{TOKEN} must contain a single visible ASCII token"
    );
    let text = Zeroizing::new(format!("Bearer {token}"));
    let mut header = HeaderValue::from_str(&text).context("invalid metrics bearer token")?;
    header.set_sensitive(true);
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_transport_rejects_remote_plaintext_and_never_echoes_credentials() {
        for url in [
            "http://remote.invalid/secret",
            "http://localhost.example/secret",
            "https://secret@host",
            "https://host?key=secret",
            "https://host/#secret",
        ] {
            let err = endpoint(url).unwrap_err().to_string();
            assert!(!err.contains("secret"));
            assert!(!err.contains("--otlp-headers"));
            assert!(!err.contains("OTLP"));
        }
        assert!(
            endpoint("https://secret@host")
                .unwrap_err()
                .to_string()
                .contains(TOKEN)
        );
        assert_eq!(
            endpoint("http://localhost:9090/base/").unwrap().as_str(),
            "http://127.0.0.1:9090/base/api/v1/query_range"
        );
        assert!(endpoint("http://[::1]:9090").is_ok());
        assert!(endpoint("https://remote.invalid").is_ok());
        assert!(bearer("secret\r\n").is_err());
        let value = bearer("secret").unwrap();
        assert!(value.is_sensitive());
        assert!(!format!("{value:?}").contains("secret"));
    }
}
