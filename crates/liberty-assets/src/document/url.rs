//! The `url` and `path` of an asset document, from the configured public
//! CDN URL ([`PublicCdnUrl`]), never from the request's `Host` header: a
//! stored URL must not be steerable by whoever sends the upload.

use liberty_core::{AssetId, DatasetScope};

/// The base of every asset document's `url` (`LIBERTY_PUBLIC_CDN_URL`):
/// an absolute `http(s)` URL without credentials, query or fragment,
/// kept without a trailing slash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicCdnUrl {
    base: String,
    host_domain: Option<String>,
}

/// Why a public CDN URL is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PublicCdnUrlError {
    /// Not a URL.
    #[error("the public CDN URL is not a URL: {0}")]
    Url(#[from] url::ParseError),
    /// Not `http` or `https`.
    #[error("the public CDN URL must be http or https, not {0}")]
    Scheme(String),
    /// Credentials, a query or a fragment, which no asset URL may carry.
    #[error("the public CDN URL may not carry credentials, a query or a fragment")]
    Extras,
}

impl PublicCdnUrl {
    /// Validates `text` as the CDN base.
    pub fn new(text: &str) -> Result<Self, PublicCdnUrlError> {
        let url = url::Url::parse(text)?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(PublicCdnUrlError::Scheme(url.scheme().to_owned()));
        }
        let extras = !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some();
        if extras {
            return Err(PublicCdnUrlError::Extras);
        }
        let host_domain = match url.host() {
            Some(url::Host::Domain(domain)) => Some(domain.to_owned()),
            Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) | None => None,
        };
        Ok(Self {
            base: url.as_str().trim_end_matches('/').to_owned(),
            host_domain,
        })
    }

    /// The default CDN base for the public API URL `api`, by
    /// `@sanity/image-url`'s own rule: a leading `https://api.` becomes
    /// `https://cdn.`; any other API URL is the CDN base as it is.
    pub fn from_api_url(api: &str) -> Result<Self, PublicCdnUrlError> {
        match api.strip_prefix("https://api.") {
            Some(rest) => Self::new(&format!("https://cdn.{rest}")),
            None => Self::new(api),
        }
    }

    /// The base, without a trailing slash.
    pub fn as_str(&self) -> &str {
        &self.base
    }

    /// The DNS host name of the CDN URL, without port; `None` when the URL
    /// uses a literal IPv4 or IPv6 address.
    pub fn host_domain(&self) -> Option<&str> {
        self.host_domain.as_deref()
    }

    /// Where asset `id` of `scope` lives: its `path` and `url`.
    pub(crate) fn locate(&self, id: &AssetId, scope: &DatasetScope) -> AssetLocation {
        let rooted = id.cdn_path(&scope.project, &scope.dataset);
        let url = format!("{}{rooted}", self.base);
        let path = rooted.trim_start_matches('/').to_owned();
        AssetLocation { path, url }
    }
}

/// An asset document's `path` (`images/<project>/<dataset>/<file>`) and
/// `url` (the CDN base and the path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AssetLocation {
    pub(crate) path: String,
    pub(crate) url: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_hosts_become_cdn_hosts_by_the_image_url_rule() {
        let derived = PublicCdnUrl::from_api_url("https://api.example.com/").unwrap();
        assert_eq!(derived.as_str(), "https://cdn.example.com");
        let local = PublicCdnUrl::from_api_url("http://p1.localhost:7350").unwrap();
        assert_eq!(local.as_str(), "http://p1.localhost:7350");
    }

    #[test]
    fn host_domain_extracts_dns_names_and_ignores_ip_literals() {
        assert_eq!(
            PublicCdnUrl::new("https://CDN.Example.COM:8443/assets/")
                .unwrap()
                .host_domain(),
            Some("cdn.example.com")
        );
        assert_eq!(
            PublicCdnUrl::new("https://cdn.example.com.:8443/")
                .unwrap()
                .host_domain(),
            Some("cdn.example.com.")
        );
        assert_eq!(
            PublicCdnUrl::new("https://localhost:7350")
                .unwrap()
                .host_domain(),
            Some("localhost")
        );
        assert_eq!(
            PublicCdnUrl::new("http://127.0.0.1:7350")
                .unwrap()
                .host_domain(),
            None
        );
        assert_eq!(
            PublicCdnUrl::new("http://[::1]:7350")
                .unwrap()
                .host_domain(),
            None
        );
    }

    #[test]
    fn refuses_what_no_asset_url_may_carry() {
        assert_eq!(
            PublicCdnUrl::new("ftp://cdn.example.com"),
            Err(PublicCdnUrlError::Scheme("ftp".into()))
        );
        for text in [
            "https://u:p@cdn.example.com",
            "https://cdn.example.com/?a=1",
            "https://cdn.example.com/#f",
        ] {
            assert_eq!(PublicCdnUrl::new(text), Err(PublicCdnUrlError::Extras));
        }
    }
}
