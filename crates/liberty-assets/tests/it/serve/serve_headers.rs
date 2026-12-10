//! Asset response headers, ranges, conditionals, disposition.
//!
//! The reference rows these pin are `headers-*`, `range-file`,
//! `if-none-match-image` and `dl-and-vanity`.

use super::serve_headers_props::disposition;
use headers::ETag;
use headers::{HeaderMapExt, IfMatch, IfNoneMatch, Range};
use http::HeaderMap;
use http::header::{
    ACCESS_CONTROL_ALLOW_ORIGIN, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY,
    CONTENT_TYPE, ETAG, VARY, X_CONTENT_TYPE_OPTIONS,
};
use liberty_assets::{
    Conditional, ContentSource, Delivery, Naming, Negotiation, Representation, Revalidated,
    ServePolicy, derived_etag, original_etag,
};
use liberty_core::{Sha1Hex, Sha256Hex};
use liberty_image::encode::{OutputFormat, SourceFormat};
use liberty_store::AssetAccess;

pub(super) const SHA1: &str = "da39a3ee5e6b4b0d3255bfef95601890afd80709";
const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn rep(content: ContentSource<'static>, len: u64) -> Representation<'static> {
    Representation {
        content,
        etag: original_etag(&SHA1.parse().unwrap()),
        last_modified: None,
        len,
        negotiation: Negotiation::Fixed,
        naming: Naming::default(),
    }
}

pub(super) fn pdf(len: u64) -> Representation<'static> {
    rep(ContentSource::Declared("application/pdf"), len)
}

pub(super) fn public() -> ServePolicy {
    ServePolicy::new(AssetAccess::Public)
}

pub(super) fn range(text: &str) -> Range {
    let mut map = HeaderMap::new();
    map.insert(http::header::RANGE, text.parse().unwrap());
    map.typed_get().unwrap()
}

pub(super) fn headers_of(delivery: &Delivery) -> &HeaderMap {
    match delivery {
        Delivery::Full(h)
        | Delivery::Revalidated(Revalidated::NotModified(h) | Revalidated::PreconditionFailed(h)) => {
            h.as_map()
        }
        Delivery::Partial { headers, .. } | Delivery::RangeNotSatisfiable { headers, .. } => {
            headers.as_map()
        }
    }
}

pub(super) fn text(map: &HeaderMap, name: http::HeaderName) -> &str {
    map.get(name).unwrap().to_str().unwrap()
}

pub(super) fn deliver(
    rep: &Representation<'_>,
    cond: &Conditional,
    range: Option<&Range>,
) -> Delivery {
    public().deliver(cond, range, rep).unwrap()
}

/// A request with `If-Match: <tag>`.
pub(super) fn if_match(tag: &str) -> Conditional {
    let mut map = HeaderMap::new();
    map.insert(http::header::IF_MATCH, tag.parse().unwrap());
    Conditional {
        if_match: map.typed_get::<IfMatch>(),
        ..Conditional::default()
    }
}

pub(super) fn if_none_match(tag: &str) -> Conditional {
    let mut map = HeaderMap::new();
    map.insert(http::header::IF_NONE_MATCH, tag.parse().unwrap());
    Conditional {
        if_none_match: map.typed_get::<IfNoneMatch>(),
        ..Conditional::default()
    }
}

#[test]
fn etag_of_original_is_quoted_sha1() {
    let tag = original_etag(&SHA1.parse().unwrap());
    let d = deliver(&pdf(10), &Conditional::default(), None);
    assert_eq!(text(headers_of(&d), ETAG), format!("\"{SHA1}\""));
    assert!(!format!("{tag:?}").contains("W/"));
}

#[test]
fn etag_of_transform_is_quoted_cache_key_prefix() {
    let mut r = rep(ContentSource::Output(OutputFormat::Webp), 10);
    r.etag = derived_etag(&KEY.parse().unwrap());
    let d = deliver(&r, &Conditional::default(), None);
    assert_eq!(text(headers_of(&d), ETAG), format!("\"{}\"", &KEY[..32]));
}

#[test]
fn every_digest_is_a_valid_etag() {
    for byte in [0x00, 0x5a, 0xff] {
        let sha1 = Sha1Hex::from_bytes([byte; 20]);
        let quoted: ETag = format!("\"{sha1}\"").parse().unwrap();
        assert_eq!(original_etag(&sha1), quoted);
        let key = Sha256Hex::from_bytes([byte; 32]);
        let quoted: ETag = format!("\"{}\"", &key.to_string()[..32]).parse().unwrap();
        assert_eq!(derived_etag(&key), quoted);
    }
}

#[test]
fn vary_accept_only_with_auto_format() {
    let mut r = rep(ContentSource::Output(OutputFormat::Webp), 10);
    let d = deliver(&r, &Conditional::default(), None);
    assert!(headers_of(&d).get(VARY).is_none());
    r.negotiation = Negotiation::ByAccept;
    let d = deliver(&r, &Conditional::default(), None);
    assert_eq!(text(headers_of(&d), VARY), "accept");
    // The 304 of such a response varies too.
    let hit = deliver(&r, &if_none_match("*"), None);
    assert_eq!(text(headers_of(&hit), VARY), "accept");
}

#[test]
fn cache_control_immutable_for_public_assets_private_for_private_mode() {
    let r = pdf(10);
    let public = ServePolicy::new(AssetAccess::Public)
        .deliver(&Conditional::default(), None, &r)
        .unwrap();
    let value = text(headers_of(&public), CACHE_CONTROL);
    for part in ["public", "max-age=31536000", "immutable"] {
        assert!(value.contains(part), "{value}");
    }
    let private = ServePolicy::new(AssetAccess::Private)
        .deliver(&Conditional::default(), None, &r)
        .unwrap();
    let value = text(headers_of(&private), CACHE_CONTROL);
    assert!(
        value.contains("private") && value.contains("no-cache"),
        "{value}"
    );
    assert!(
        !value.contains("public") && !value.contains("immutable"),
        "{value}"
    );
}

#[test]
fn active_content_is_attachment() {
    for content_type in [
        "text/html",
        "text/html; charset=utf-8",
        "application/xhtml+xml",
        "application/javascript",
        "text/javascript",
        "application/xml",
        "text/xml",
        "application/octet-stream",
        "application/x-unknown",
        "not a media type",
    ] {
        let got = disposition(Naming::default(), ContentSource::Declared(content_type));
        assert_eq!(got.as_deref(), Some("attachment"), "{content_type}");
        let named = Naming {
            vanity: Some("x.html"),
            ..Naming::default()
        };
        let got = disposition(named, ContentSource::Declared(content_type)).unwrap();
        assert!(
            got.starts_with("attachment; filename=\"x.html\""),
            "{content_type}: {got}"
        );
    }
    for content_type in [
        "application/pdf",
        "image/png",
        "text/plain",
        "video/mp4",
        "audio/mpeg",
    ] {
        let got = disposition(Naming::default(), ContentSource::Declared(content_type));
        assert_eq!(got, None, "{content_type}");
    }
    // An unknown source format is opaque bytes: attachment too.
    let got = disposition(Naming::default(), ContentSource::Image(SourceFormat::Other));
    assert_eq!(got.as_deref(), Some("attachment"));
}

#[test]
fn unparseable_declared_type_is_served_as_octet_stream() {
    let r = rep(ContentSource::Declared("not a media type"), 1);
    let d = deliver(&r, &Conditional::default(), None);
    assert_eq!(
        text(headers_of(&d), CONTENT_TYPE),
        "application/octet-stream"
    );
}

#[test]
fn image_content_type_is_sniffed_not_declared() {
    // The only way to name an image's type is the format its bytes were
    // sniffed or encoded as; there is no place to put a client's claim.
    let png = rep(ContentSource::Image(SourceFormat::Png), 1);
    let d = deliver(&png, &Conditional::default(), None);
    assert_eq!(text(headers_of(&d), CONTENT_TYPE), "image/png");
    let webp = rep(ContentSource::Output(OutputFormat::Webp), 1);
    let d = deliver(&webp, &Conditional::default(), None);
    assert_eq!(text(headers_of(&d), CONTENT_TYPE), "image/webp");
    let svg = rep(ContentSource::Image(SourceFormat::Svg), 1);
    let d = deliver(&svg, &Conditional::default(), None);
    assert_eq!(text(headers_of(&d), CONTENT_TYPE), "image/svg+xml");
    assert!(headers_of(&d).get(CONTENT_DISPOSITION).is_none());
}

const SANDBOX: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:";

/// Every status the policy can answer, for one representation.
fn every_delivery(r: &Representation<'_>, access: AssetAccess) -> Vec<Delivery> {
    let conds = [
        Conditional::default(),
        if_none_match("*"),
        if_match("\"other\""),
    ];
    let ranges = [None, Some(range("bytes=0-9")), Some(range("bytes=500-"))];
    let mut all = Vec::new();
    for cond in &conds {
        for range in &ranges {
            all.push(
                ServePolicy::new(access)
                    .deliver(cond, range.as_ref(), r)
                    .unwrap(),
            );
        }
    }
    all
}

#[test]
fn every_response_has_nosniff_sandbox_csp_and_any_origin() {
    let kinds = [
        ContentSource::Declared("text/html"),
        ContentSource::Declared("application/pdf"),
        ContentSource::Declared("image/svg+xml"),
        ContentSource::Declared("application/octet-stream"),
        ContentSource::Image(SourceFormat::Png),
        ContentSource::Output(OutputFormat::Webp),
    ];
    for content in kinds {
        for access in [AssetAccess::Public, AssetAccess::Private] {
            for d in every_delivery(&rep(content, 100), access) {
                let map = headers_of(&d);
                assert_eq!(text(map, X_CONTENT_TYPE_OPTIONS), "nosniff", "{d:?}");
                assert_eq!(text(map, CONTENT_SECURITY_POLICY), SANDBOX, "{d:?}");
                // The hosted CDN lets any page read an asset (fixture
                // `headers-original-image`); no credentials go with it.
                assert_eq!(text(map, ACCESS_CONTROL_ALLOW_ORIGIN), "*", "{d:?}");
            }
        }
    }
}
