//! SSRF-safe, DNS-pinned outbound HTTP(S) client for mirroring a Content Lake.
//!
//! Security invariants (human review):
//! - HTTPS-only by default; plain HTTP allowed ONLY when `allow_loopback` is
//!   explicitly set AND every resolved address is loopback.
//! - Reuses `liberty_manage::webhook::{NetworkPolicy, allowed_addresses}` and
//!   `webhooks::transport::pinned_client` so DNS rebinding is impossible.
//! - Refuses all 3xx redirects (`MirrorError::RedirectRefused`).
//! - Sends `Authorization: Bearer ...` ONLY to `source_url`'s exact origin.
//! - Asset downloads verify the document's `url` origin strictly matches
//!   `source_cdn_url` or `source_url`, and cap streamed bytes via `ContentHasher`.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use http::header::{ACCEPT, AUTHORIZATION, HeaderValue};
use http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use liberty_assets::{ContentDigests, ContentHasher};
use liberty_core::DatasetName;
use liberty_manage::webhook::{
    HostResolver, NetworkPolicy, SystemResolver, TargetUrl, Unreachable, allowed_addresses,
};
use rustls::ClientConfig;
use tokio::time::{error::Elapsed, timeout};
use url::{Origin, Url};
use zeroize::Zeroizing;

mod url_policy;

use self::url_policy::{
    is_allowed_asset_path, join_api_path, parse_base_url, path_prefix, raw_url_path, sanitize_url,
};

use super::{MirrorError, SourceToken, redact};
use crate::background::pinned_client;
use crate::oidc::public_tls;

/// Overall wall-clock cap for downloading one asset binary (Slowloris defense).
const ASSET_TRANSFER_TIMEOUT: Duration = Duration::from_secs(300);

/// DNS-pinned outbound client scoped to one source API origin and optional CDN origin.
#[derive(Clone)]
pub(crate) struct SourceClient {
    source_base: Url,
    source_origin: Origin,
    source_prefix: String,
    cdn_origin: Option<Origin>,
    cdn_prefix: Option<String>,
    token: Option<SourceToken>,
    allow_loopback: bool,
    policy: NetworkPolicy,
    resolver: Arc<dyn HostResolver>,
    tls: Arc<ClientConfig>,
    connect_timeout: Duration,
    idle_timeout: Duration,
}

impl SourceClient {
    /// Validates `source_url` and optional `source_cdn_url` and builds a pinned client.
    pub(crate) fn new(
        source_url: &str,
        source_cdn_url: Option<&str>,
        token: Option<SourceToken>,
        allow_loopback: bool,
        connect_timeout: Duration,
        idle_timeout: Duration,
    ) -> Result<Self, MirrorError> {
        let source_base = parse_base_url(source_url, allow_loopback)?;
        let source_origin = source_base.origin();
        let source_prefix = path_prefix(&source_base);
        let cdn_url = source_cdn_url
            .map(|raw| parse_base_url(raw, allow_loopback))
            .transpose()?;
        let cdn_origin = cdn_url.as_ref().map(Url::origin);
        let cdn_prefix = cdn_url.as_ref().map(path_prefix);
        let policy = if allow_loopback {
            NetworkPolicy::public_and_loopback()
        } else {
            NetworkPolicy::default()
        };
        let tls = Arc::new(
            public_tls().map_err(|e| MirrorError::Transport(format!("TLS init failed: {e}")))?,
        );
        Ok(Self {
            source_base,
            source_origin,
            source_prefix,
            cdn_origin,
            cdn_prefix,
            token,
            allow_loopback,
            policy,
            resolver: Arc::new(SystemResolver),
            tls,
            connect_timeout,
            idle_timeout,
        })
    }

    /// Sanitized source base URL safe to persist in `public.mirror_state.source_url`
    /// (scheme + host + optional port + path; zero userinfo, query, or fragment).
    pub(crate) fn sanitized_source_url(&self) -> String {
        sanitize_url(&self.source_base)
    }

    /// Opens the full-dataset SSE listener stream (`includeResult=true`,
    /// `includePreviousRevision=true`, `includeMutations=false`,
    /// `includeAllVersions=true`, `enableResume=true`).
    pub(crate) async fn open_listen(
        &self,
        api_version: &str,
        dataset: &DatasetName,
        last_event_id: Option<&str>,
    ) -> Result<hyper::body::Incoming, MirrorError> {
        let mut url = join_api_path(&self.source_base, api_version, "data/listen", dataset)?;
        url.query_pairs_mut()
            .append_pair("query", "*")
            .append_pair("includeResult", "true")
            .append_pair("includePreviousRevision", "true")
            .append_pair("includeMutations", "false")
            .append_pair("includeAllVersions", "true")
            .append_pair("enableResume", "true");
        let mut headers = vec![(ACCEPT, HeaderValue::from_static("text/event-stream"))];
        if let Some(cursor) = last_event_id {
            let value = HeaderValue::from_str(cursor).map_err(|err| {
                redact(
                    err,
                    MirrorError::Protocol("unusable Last-Event-ID header value"),
                )
            })?;
            headers.push((
                http::header::HeaderName::from_static("last-event-id"),
                value,
            ));
        }
        self.send_get(&url, headers, true).await
    }

    /// Opens the streaming NDJSON baseline export endpoint.
    pub(crate) async fn open_export(
        &self,
        api_version: &str,
        dataset: &DatasetName,
    ) -> Result<hyper::body::Incoming, MirrorError> {
        let url = join_api_path(&self.source_base, api_version, "data/export", dataset)?;
        let headers = vec![(ACCEPT, HeaderValue::from_static("application/x-ndjson"))];
        self.send_get(&url, headers, true).await
    }

    /// Validates that `asset_url` matches the configured CDN or source origin
    /// (and asset path prefix), streams the binary up to `max_bytes` within the
    /// overall transfer deadline, and computes SHA-1 + SHA-256 on the fly.
    pub(crate) async fn download_asset(
        &self,
        asset_url: &str,
        max_bytes: u64,
    ) -> Result<(axum::body::Bytes, ContentDigests), MirrorError> {
        let url = self.validate_asset_url(asset_url)?;
        let send_token = url.origin() == self.source_origin
            && url.query().is_none()
            && url.fragment().is_none()
            && is_allowed_asset_path(url.path(), &self.source_prefix);
        let mut body = self.send_get(&url, Vec::new(), send_token).await?;
        let idle_timeout = self.idle_timeout;
        timeout(ASSET_TRANSFER_TIMEOUT, async move {
            let mut hasher = ContentHasher::new(max_bytes);
            let mut collected = Vec::new();
            while let Some(frame) = timeout(idle_timeout, body.frame())
                .await
                .map_err(|Elapsed { .. }| MirrorError::Timeout)?
            {
                let frame = frame.map_err(|e| MirrorError::Transport(e.to_string()))?;
                if let Some(chunk) = frame.data_ref() {
                    hasher.update(chunk).map_err(|err| {
                        redact(err, MirrorError::AssetVerification("asset_too_large"))
                    })?;
                    collected.extend_from_slice(chunk);
                }
            }
            Ok((axum::body::Bytes::from(collected), hasher.finish()))
        })
        .await
        .map_err(|Elapsed { .. }| MirrorError::Timeout)?
    }

    /// Validates an untrusted asset document's `url` field against the allowed
    /// source/CDN origins and `/images/` or `/files/` asset path prefix before
    /// any network lookup or bearer token attachment.
    pub(crate) fn validate_asset_url(&self, raw: &str) -> Result<Url, MirrorError> {
        let url = Url::parse(raw).map_err(|err| redact(err, MirrorError::AssetOriginRefused))?;
        if !matches!(url.scheme(), "https" | "http")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(MirrorError::AssetOriginRefused);
        }
        let Some(raw_path) = raw_url_path(raw) else {
            return Err(MirrorError::AssetOriginRefused);
        };
        let origin = url.origin();
        let allowed = if origin == self.source_origin {
            url.query().is_none()
                && url.fragment().is_none()
                && is_allowed_asset_path(raw_path, &self.source_prefix)
                && is_allowed_asset_path(url.path(), &self.source_prefix)
        } else if let (Some(cdn_origin), Some(cdn_prefix)) = (&self.cdn_origin, &self.cdn_prefix)
            && cdn_origin == &origin
        {
            is_allowed_asset_path(raw_path, cdn_prefix)
                && is_allowed_asset_path(url.path(), cdn_prefix)
        } else {
            false
        };
        if !allowed {
            return Err(MirrorError::AssetOriginRefused);
        }
        if url.scheme() == "http" && !self.allow_loopback {
            return Err(MirrorError::NetworkRefused(
                "http requires --allow-loopback",
            ));
        }
        Ok(url)
    }

    async fn send_get(
        &self,
        url: &Url,
        extra_headers: Vec<(http::header::HeaderName, HeaderValue)>,
        attach_token: bool,
    ) -> Result<hyper::body::Incoming, MirrorError> {
        let addresses = self.resolve_and_check(url).await?;
        let client = pinned_client(addresses, &self.tls, url.scheme() == "https");
        let mut builder = Request::get(url.as_str());
        for (name, value) in extra_headers {
            builder = builder.header(name, value);
        }
        if attach_token
            && url.origin() == self.source_origin
            && let Some(token) = &self.token
        {
            let bearer = Zeroizing::new(format!("Bearer {}", token.expose()));
            let mut value = HeaderValue::from_str(bearer.as_str()).map_err(|err| {
                redact(
                    err,
                    MirrorError::InvalidUrl("invalid bearer token characters"),
                )
            })?;
            value.set_sensitive(true);
            builder = builder.header(AUTHORIZATION, value);
        }
        let request = builder.body(Body::empty()).map_err(|err| {
            redact(
                err,
                MirrorError::InvalidUrl("could not construct HTTP request"),
            )
        })?;
        let response = timeout(self.connect_timeout, client.request(request))
            .await
            .map_err(|Elapsed { .. }| MirrorError::Timeout)?
            .map_err(|e| MirrorError::Transport(e.to_string()))?;
        let status = response.status();
        if status.is_redirection() {
            return Err(MirrorError::RedirectRefused);
        }
        if status != StatusCode::OK {
            return Err(MirrorError::HttpStatus(status.as_u16()));
        }
        Ok(response.into_body())
    }

    async fn resolve_and_check(&self, url: &Url) -> Result<Vec<IpAddr>, MirrorError> {
        let target = TargetUrl::try_from(url.as_str())
            .map_err(|err| redact(err, MirrorError::InvalidUrl("invalid target URL")))?;
        let addresses = allowed_addresses(&target, &self.policy, self.resolver.as_ref())
            .await
            .map_err(|err| match err {
                Unreachable::NotAllowed(_) => {
                    MirrorError::NetworkRefused("resolved address blocked by SSRF policy")
                }
                Unreachable::NotResolvable { .. } => {
                    MirrorError::NetworkRefused("hostname could not be resolved")
                }
            })?;
        // Plain HTTP is strictly limited to loopback addresses, even if `--allow-loopback` is set.
        if url.scheme() == "http" && !addresses.iter().all(IpAddr::is_loopback) {
            return Err(MirrorError::NetworkRefused(
                "plain HTTP is only allowed for loopback addresses",
            ));
        }
        Ok(addresses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(
        source: &str,
        cdn: Option<&str>,
        allow_loopback: bool,
    ) -> Result<SourceClient, MirrorError> {
        SourceClient::new(
            source,
            cdn,
            None,
            allow_loopback,
            Duration::from_secs(5),
            Duration::from_secs(5),
        )
    }

    #[test]
    fn refuses_plain_http_without_allow_loopback() {
        assert!(matches!(
            client("http://127.0.0.1:8080", None, false),
            Err(MirrorError::NetworkRefused(_))
        ));
    }

    #[test]
    fn refuses_credentials_in_source_url() {
        assert!(matches!(
            client("https://user:secret@example.com", None, false),
            Err(MirrorError::InvalidUrl(_))
        ));
    }

    #[test]
    fn asset_url_must_match_allowed_origin() {
        let c = client(
            "https://src.example.com",
            Some("https://cdn.example.com"),
            false,
        )
        .unwrap();
        assert!(
            c.validate_asset_url("https://cdn.example.com/images/p/d/abc.png")
                .is_ok()
        );
        assert!(
            c.validate_asset_url("https://src.example.com/images/p/d/abc.png")
                .is_ok()
        );
        assert!(
            c.validate_asset_url("https://src.example.com/files/p/d/abc.pdf")
                .is_ok()
        );
        assert!(matches!(
            c.validate_asset_url("https://src.example.com/v2025-02-19/projects"),
            Err(MirrorError::AssetOriginRefused)
        ));
        assert!(matches!(
            c.validate_asset_url("https://src.example.com/images/../admin/secret"),
            Err(MirrorError::AssetOriginRefused)
        ));
        assert!(matches!(
            c.validate_asset_url("https://evil.example.net/images/p/d/abc.png"),
            Err(MirrorError::AssetOriginRefused)
        ));
        assert!(matches!(
            c.validate_asset_url("http://169.254.169.254/latest/meta-data/"),
            Err(MirrorError::AssetOriginRefused)
        ));

        let prefixed = client("https://src.example.com/api", None, false).unwrap();
        assert!(
            prefixed
                .validate_asset_url("https://src.example.com/api/images/p/d/a.png")
                .is_ok()
        );
        assert!(matches!(
            prefixed.validate_asset_url("https://src.example.com/images/p/d/a.png"),
            Err(MirrorError::AssetOriginRefused)
        ));
    }

    #[test]
    fn m2_rejects_percent_encoded_traversal_and_same_origin_query_or_fragment() {
        let c = client(
            "https://src.example.com",
            Some("https://cdn.example.com"),
            false,
        )
        .unwrap();
        for bad in [
            "https://src.example.com/images/%2e%2e/v2025-02-19/projects",
            "https://src.example.com/images/%2E%2E/v2025-02-19/projects",
            "https://src.example.com/files/%2e/secret",
            "https://src.example.com/images/p/d%2f..%2fsecret",
            "https://src.example.com/images/p/d%5csecret",
            "https://src.example.com/images/p/d%00.png",
            "https://src.example.com/images/p/d%2",
            "https://src.example.com/images/p/d%ZZ",
            "https://src.example.com/images//a.png",
            "https://src.example.com/images/p/d/abc.png?download=1",
            "https://src.example.com/images/p/d/abc.png#frag",
            "https://cdn.example.com/images/%2e%2e/secret",
            "https://src.example.com/images/%252e%252e/v2025-02-19/projects",
            "https://src.example.com/images/%25252e%25252e/v2025-02-19/projects",
            "https://src.example.com/images/..;/v2025-02-19/projects",
            "https://src.example.com/images/p/d;foo=1/abc.png",
        ] {
            assert!(
                matches!(
                    c.validate_asset_url(bad),
                    Err(MirrorError::AssetOriginRefused)
                ),
                "expected AssetOriginRefused for {bad}"
            );
        }
        assert!(
            c.validate_asset_url("https://src.example.com/files/p/d/hello%20world.pdf")
                .is_ok()
        );

        let ds: DatasetName = "prod".parse().unwrap();
        for bad_ver in [".", "..", "/../", ""] {
            assert!(
                matches!(
                    url_policy::join_api_path(&c.source_base, bad_ver, "data/export", &ds),
                    Err(MirrorError::InvalidUrl(_))
                ),
                "expected InvalidUrl for api_version {bad_ver:?}"
            );
        }
    }

    #[tokio::test]
    async fn refuses_plain_http_to_non_loopback_even_with_allow_loopback() {
        let c = client("http://93.184.216.34:80", None, true).unwrap();
        let url = Url::parse("http://93.184.216.34:80/v2025-02-19/data/export/prod").unwrap();
        assert!(matches!(
            c.resolve_and_check(&url).await,
            Err(MirrorError::NetworkRefused(_))
        ));
    }

    #[tokio::test]
    async fn refuses_loopback_without_flag_and_blocks_metadata_with_flag() {
        let no_loop = client("https://127.0.0.1:8443", None, false).unwrap();
        let loop_url = Url::parse("https://127.0.0.1:8443/").unwrap();
        assert!(matches!(
            no_loop.resolve_and_check(&loop_url).await,
            Err(MirrorError::NetworkRefused(_))
        ));

        let with_loop = client("http://127.0.0.1:8080", None, true).unwrap();
        assert!(
            with_loop
                .resolve_and_check(&Url::parse("http://127.0.0.1:8080/").unwrap())
                .await
                .is_ok()
        );
        let meta = Url::parse("https://169.254.169.254/").unwrap();
        assert!(matches!(
            with_loop.resolve_and_check(&meta).await,
            Err(MirrorError::NetworkRefused(_))
        ));
    }
}
