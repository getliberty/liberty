//! Edge-safe CDN caching headers for `GET|POST /data/query` (Cloudflare & Fastly).
//!
//! **Security (human review):** this pure policy decides whether a shared edge
//! CDN may store a `/data/query` response. It fails closed to
//! `Cache-Control: private, no-store` whenever the request is not an anonymous,
//! subdomain-routed, non-CORS `GET`/`HEAD` against a `Public` dataset in the
//! `Published` perspective (rejecting any `Authorization`/`Cookie`,
//! `X-Sanity-Project-ID`, or `Origin` header, as well as `cacheMode=noStale`
//! and `explain`). `Cache-Tag` and `Surrogate-Key` are derived exclusively
//! from the response's own `syncTags` (`super::sync_tags`) and omitted on
//! every non-cacheable response.

use http::header::{AUTHORIZATION, CACHE_CONTROL, COOKIE, HeaderName, HeaderValue, ORIGIN, VARY};
use http::{HeaderMap, Method};
use liberty_auth::Identity;
use liberty_core::{AclMode, Perspective};
use liberty_wire::CacheMode;

use crate::host::PROJECT_ID_HEADER;

const CACHE_TAG: HeaderName = HeaderName::from_static("cache-tag");
const SURROGATE_KEY: HeaderName = HeaderName::from_static("surrogate-key");

const PUBLIC_CACHE_CONTROL: HeaderValue =
    HeaderValue::from_static("public, max-age=0, s-maxage=60, stale-while-revalidate=3600");
/// `CorsLayer` appends `Vary: origin, access-control-request-method, access-control-request-headers`
/// on every response, so these values omit `Origin` to avoid duplicating it in `Vary`.
const PUBLIC_VARY: HeaderValue = HeaderValue::from_static("Accept-Encoding, Authorization, Cookie");

const PRIVATE_CACHE_CONTROL: HeaderValue = HeaderValue::from_static("private, no-store");
const PRIVATE_VARY: HeaderValue = HeaderValue::from_static("Authorization, Cookie");

/// Upper bound in bytes for `Cache-Tag` / `Surrogate-Key` header values
/// (well below Cloudflare and Fastly's 16 KiB per-header limits).
const MAX_TAG_HEADER_BYTES: usize = 4096;

/// Request-header and identity classification for shared edge caching on `/data/query`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestCacheability {
    /// Anonymous, subdomain-routed, non-CORS request.
    PublicCandidate,
    /// Authenticated or carries `Authorization` / `Cookie`.
    Credentialed,
    /// Carries `X-Sanity-Project-ID` (global-host header routing cannot be safely
    /// keyed by shared CDNs such as Cloudflare).
    ProjectHeaderRouted,
    /// Carries `Origin` (CORS-reflected responses must never poison shared CDNs).
    CrossOrigin,
}

impl RequestCacheability {
    /// Classifies request headers before identity resolution.
    pub(super) fn from_headers(headers: &HeaderMap) -> Self {
        if headers.contains_key(AUTHORIZATION) || headers.contains_key(COOKIE) {
            Self::Credentialed
        } else if headers.contains_key(PROJECT_ID_HEADER) {
            Self::ProjectHeaderRouted
        } else if headers.contains_key(ORIGIN) {
            Self::CrossOrigin
        } else {
            Self::PublicCandidate
        }
    }

    /// Fails closed to [`Self::Credentialed`] when an authenticated identity is attached.
    pub(super) fn with_identity(self, identity: &Identity) -> Self {
        if identity.user.is_some() || identity.holds_role() {
            Self::Credentialed
        } else {
            self
        }
    }
}

/// All request and dataset facts needed to decide `/data/query` edge caching.
#[derive(Debug, Clone, Copy)]
pub(super) struct EdgeCacheInput<'a> {
    pub(super) method: &'a Method,
    pub(super) request: RequestCacheability,
    pub(super) acl_mode: Option<AclMode>,
    pub(super) perspective: &'a Perspective,
    pub(super) cache_mode: Option<CacheMode>,
    pub(super) explain_requested: bool,
    pub(super) sync_tags: Option<&'a [String]>,
}

/// Typed CDN caching headers computed by [`edge_cache_headers`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EdgeCacheHeaders {
    pub(super) cache_control: HeaderValue,
    pub(super) vary: HeaderValue,
    pub(super) cache_tag: Option<HeaderValue>,
    pub(super) surrogate_key: Option<HeaderValue>,
}

impl EdgeCacheHeaders {
    /// Applies the computed caching headers to an HTTP response header map.
    pub(super) fn apply(self, headers: &mut HeaderMap) {
        headers.insert(CACHE_CONTROL, self.cache_control);
        headers.insert(VARY, self.vary);
        if let Some(tag) = self.cache_tag {
            headers.insert(CACHE_TAG, tag);
        }
        if let Some(key) = self.surrogate_key {
            headers.insert(SURROGATE_KEY, key);
        }
    }
}

/// Computes the exact CDN cache headers for a `/data/query` response.
pub(super) fn edge_cache_headers(input: &EdgeCacheInput<'_>) -> EdgeCacheHeaders {
    if !is_edge_cacheable(input) {
        return EdgeCacheHeaders {
            cache_control: PRIVATE_CACHE_CONTROL,
            vary: PRIVATE_VARY,
            cache_tag: None,
            surrogate_key: None,
        };
    }
    let (cache_tag, surrogate_key) = input.sync_tags.map_or((None, None), format_edge_tags);
    EdgeCacheHeaders {
        cache_control: PUBLIC_CACHE_CONTROL,
        vary: PUBLIC_VARY,
        cache_tag,
        surrogate_key,
    }
}

fn is_edge_cacheable(input: &EdgeCacheInput<'_>) -> bool {
    matches!(*input.method, Method::GET | Method::HEAD)
        && input.request == RequestCacheability::PublicCandidate
        && input.acl_mode == Some(AclMode::Public)
        && *input.perspective == Perspective::Published
        && !matches!(input.cache_mode, Some(CacheMode::NoStale))
        && !input.explain_requested
}

/// Validates and bounds `sync_tags` into Cloudflare (`Cache-Tag`, comma-separated)
/// and Fastly/Varnish (`Surrogate-Key`, space-separated) header values.
fn format_edge_tags(tags: &[String]) -> (Option<HeaderValue>, Option<HeaderValue>) {
    let mut csv = String::new();
    let mut spaced = String::new();
    for tag in tags {
        if !is_valid_edge_tag(tag) {
            continue;
        }
        let added = tag.len() + usize::from(!csv.is_empty());
        if csv.len() + added > MAX_TAG_HEADER_BYTES {
            break;
        }
        if !csv.is_empty() {
            csv.push(',');
            spaced.push(' ');
        }
        csv.push_str(tag);
        spaced.push_str(tag);
    }
    if csv.is_empty() {
        return (None, None);
    }
    // Every accepted byte is ASCII graphic (0x21..=0x7E) plus `,` or ` `, all valid in HeaderValue.
    (
        HeaderValue::from_str(&csv).ok(),
        HeaderValue::from_str(&spaced).ok(),
    )
}

fn is_valid_edge_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b',')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn public_input(tags: &[String]) -> EdgeCacheInput<'_> {
        EdgeCacheInput {
            method: &Method::GET,
            request: RequestCacheability::PublicCandidate,
            acl_mode: Some(AclMode::Public),
            perspective: &Perspective::Published,
            cache_mode: None,
            explain_requested: false,
            sync_tags: Some(tags),
        }
    }

    #[test]
    fn public_get_and_head_emit_edge_cache_headers_and_tags() {
        let tags = vec![
            "s1:0123456789abcdef".to_owned(),
            "s1:fedcba9876543210".to_owned(),
        ];
        for method in [Method::GET, Method::HEAD] {
            let input = EdgeCacheInput {
                method: &method,
                ..public_input(&tags)
            };
            let out = edge_cache_headers(&input);
            assert_eq!(out.cache_control, PUBLIC_CACHE_CONTROL);
            assert_eq!(out.vary, PUBLIC_VARY);
            assert_eq!(
                out.cache_tag.as_ref().and_then(|v| v.to_str().ok()),
                Some("s1:0123456789abcdef,s1:fedcba9876543210")
            );
            assert_eq!(
                out.surrogate_key.as_ref().and_then(|v| v.to_str().ok()),
                Some("s1:0123456789abcdef s1:fedcba9876543210")
            );
        }
    }

    #[test]
    fn every_private_condition_forces_private_no_store_without_tags() {
        let tags = vec!["s1:0123456789abcdef".to_owned()];
        let stack: Perspective = "rA,drafts".parse().unwrap();
        let cases: [(&str, EdgeCacheInput<'_>); 11] = [
            (
                "POST",
                EdgeCacheInput {
                    method: &Method::POST,
                    ..public_input(&tags)
                },
            ),
            (
                "credentials",
                EdgeCacheInput {
                    request: RequestCacheability::Credentialed,
                    ..public_input(&tags)
                },
            ),
            (
                "X-Sanity-Project-ID header",
                EdgeCacheInput {
                    request: RequestCacheability::ProjectHeaderRouted,
                    ..public_input(&tags)
                },
            ),
            (
                "Origin header",
                EdgeCacheInput {
                    request: RequestCacheability::CrossOrigin,
                    ..public_input(&tags)
                },
            ),
            (
                "private dataset",
                EdgeCacheInput {
                    acl_mode: Some(AclMode::Private),
                    ..public_input(&tags)
                },
            ),
            (
                "missing acl_mode fails closed",
                EdgeCacheInput {
                    acl_mode: None,
                    ..public_input(&tags)
                },
            ),
            (
                "raw perspective",
                EdgeCacheInput {
                    perspective: &Perspective::Raw,
                    ..public_input(&tags)
                },
            ),
            (
                "drafts perspective",
                EdgeCacheInput {
                    perspective: &Perspective::Drafts,
                    ..public_input(&tags)
                },
            ),
            (
                "release stack perspective",
                EdgeCacheInput {
                    perspective: &stack,
                    ..public_input(&tags)
                },
            ),
            (
                "cacheMode=noStale",
                EdgeCacheInput {
                    cache_mode: Some(CacheMode::NoStale),
                    ..public_input(&tags)
                },
            ),
            (
                "explain requested",
                EdgeCacheInput {
                    explain_requested: true,
                    ..public_input(&tags)
                },
            ),
        ];
        for (label, input) in cases {
            let out = edge_cache_headers(&input);
            assert_eq!(out.cache_control, PRIVATE_CACHE_CONTROL, "{label}");
            assert_eq!(out.vary, PRIVATE_VARY, "{label}");
            assert_eq!(out.cache_tag, None, "{label}");
            assert_eq!(out.surrogate_key, None, "{label}");
        }
    }

    #[test]
    fn invalid_tags_are_filtered_and_header_size_is_bounded() {
        let dirty = vec![
            String::new(),
            "bad tag".to_owned(),
            "bad,tag".to_owned(),
            "bad\r\ntag".to_owned(),
            "s1:valid123".to_owned(),
        ];
        let out = edge_cache_headers(&public_input(&dirty));
        assert_eq!(
            out.cache_tag.as_ref().and_then(|v| v.to_str().ok()),
            Some("s1:valid123")
        );
        assert_eq!(
            out.surrogate_key.as_ref().and_then(|v| v.to_str().ok()),
            Some("s1:valid123")
        );

        let many: Vec<String> = (0..500).map(|i| format!("s1:{i:016x}")).collect();
        let bounded = edge_cache_headers(&public_input(&many));
        let csv = bounded.cache_tag.unwrap();
        let spaced = bounded.surrogate_key.unwrap();
        assert!(csv.len() <= MAX_TAG_HEADER_BYTES);
        assert_eq!(csv.len(), spaced.len());
        assert!(
            csv.to_str()
                .unwrap()
                .split(',')
                .all(|tag| tag.len() == "s1:0000000000000000".len()),
            "tags must never be truncated mid-tag"
        );
    }
}
