//! Conditional requests (RFC 9110 section 13): `If-Match`,
//! `If-Unmodified-Since`, `If-None-Match`, `If-Modified-Since`, `If-Range`. Reference row: `if-none-match-image`.

use std::time::{Duration, SystemTime};

use headers::{IfModifiedSince, IfRange, IfUnmodifiedSince};
use http::header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, X_CONTENT_TYPE_OPTIONS};
use liberty_assets::{Conditional, Delivery, Revalidated, original_etag};
use liberty_core::Sha1Hex;

use super::serve_headers::{SHA1, deliver, headers_of, if_match, if_none_match, pdf, range, text};

#[test]
fn if_range_mismatch_serves_full() {
    let matching = Conditional {
        if_range: Some(IfRange::etag(original_etag(&SHA1.parse().unwrap()))),
        ..Conditional::default()
    };
    let stale = Conditional {
        if_range: Some(IfRange::etag(original_etag(&Sha1Hex::from_bytes(
            [0xab; 20],
        )))),
        ..Conditional::default()
    };
    let r = range("bytes=0-9");
    assert!(matches!(
        deliver(&pdf(100), &matching, Some(&r)),
        Delivery::Partial { .. }
    ));
    assert!(matches!(
        deliver(&pdf(100), &stale, Some(&r)),
        Delivery::Full(_)
    ));
}

#[test]
fn if_range_date_must_equal_last_modified() {
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let mut with_date = pdf(100);
    with_date.last_modified = Some(modified);
    let current = Conditional {
        if_range: Some(IfRange::date(modified)),
        ..Conditional::default()
    };
    let old = Conditional {
        if_range: Some(IfRange::date(modified - Duration::from_secs(3600))),
        ..Conditional::default()
    };
    let r = range("bytes=0-9");
    assert!(matches!(
        deliver(&with_date, &current, Some(&r)),
        Delivery::Partial { .. }
    ));
    assert!(matches!(
        deliver(&with_date, &old, Some(&r)),
        Delivery::Full(_)
    ));
    // A client date later than Last-Modified is not an exact match either.
    let newer = Conditional {
        if_range: Some(IfRange::date(modified + Duration::from_secs(3600))),
        ..Conditional::default()
    };
    assert!(matches!(
        deliver(&with_date, &newer, Some(&r)),
        Delivery::Full(_)
    ));
    // No Last-Modified to compare against: the date cannot be confirmed.
    assert!(matches!(
        deliver(&pdf(100), &current, Some(&r)),
        Delivery::Full(_)
    ));
}

#[test]
fn if_none_match_strong_etag_is_304() {
    let hit = deliver(&pdf(10), &if_none_match(&format!("\"{SHA1}\"")), None);
    let Delivery::Revalidated(Revalidated::NotModified(h)) = &hit else {
        panic!("{hit:?}")
    };
    assert_eq!(text(h.as_map(), ETAG), format!("\"{SHA1}\""));
    assert!(h.as_map().get(CONTENT_LENGTH).is_none());
    assert!(h.as_map().get(CONTENT_TYPE).is_none());
    assert!(h.as_map().get(X_CONTENT_TYPE_OPTIONS).is_some());
    assert!(h.as_map().get(CACHE_CONTROL).is_some());

    for tag in [
        format!("W/\"{SHA1}\""),
        format!("\"x\", \"{SHA1}\""),
        "*".to_owned(),
    ] {
        let d = deliver(&pdf(10), &if_none_match(&tag), None);
        assert!(
            matches!(d, Delivery::Revalidated(Revalidated::NotModified(_))),
            "{tag}"
        );
    }
    let miss = deliver(&pdf(10), &if_none_match("\"other\""), None);
    assert!(matches!(miss, Delivery::Full(_)));
}

#[test]
fn if_none_match_wins_over_if_modified_since_and_range() {
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let mut r = pdf(100);
    r.last_modified = Some(modified);
    let since = IfModifiedSince::from(modified + Duration::from_secs(10));
    // A mismatching tag means "changed", whatever If-Modified-Since says.
    let cond = Conditional {
        if_modified_since: Some(since),
        ..if_none_match("\"other\"")
    };
    assert!(matches!(deliver(&r, &cond, None), Delivery::Full(_)));
    // A 304 beats a satisfiable range.
    let hit = if_none_match(&format!("\"{SHA1}\""));
    assert!(matches!(
        deliver(&r, &hit, Some(&range("bytes=0-1"))),
        Delivery::Revalidated(Revalidated::NotModified(_))
    ));
}

#[test]
fn if_modified_since_is_304_only_when_not_newer() {
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let mut r = pdf(10);
    r.last_modified = Some(modified);
    let cond = |at: SystemTime| Conditional {
        if_modified_since: Some(IfModifiedSince::from(at)),
        ..Conditional::default()
    };
    assert!(matches!(
        deliver(&r, &cond(modified), None),
        Delivery::Revalidated(Revalidated::NotModified(_))
    ));
    let older = modified - Duration::from_secs(60);
    assert!(matches!(deliver(&r, &cond(older), None), Delivery::Full(_)));
    // Without a Last-Modified there is nothing to compare: serve it.
    assert!(matches!(
        deliver(&pdf(10), &cond(modified), None),
        Delivery::Full(_)
    ));
}

#[test]
fn failed_if_match_or_if_unmodified_since_is_412() {
    let current = format!("\"{SHA1}\"");
    for tag in [current.as_str(), "*", "\"x\", \"{SHA1}\""] {
        let tag = tag.replace("{SHA1}", SHA1);
        let d = deliver(&pdf(10), &if_match(&tag), None);
        assert!(matches!(d, Delivery::Full(_)), "{tag}: {d:?}");
    }
    // If-Match compares strongly: a weak tag never matches.
    for tag in ["\"other\"".to_owned(), format!("W/{current}")] {
        let d = deliver(&pdf(10), &if_match(&tag), Some(&range("bytes=0-1")));
        let Delivery::Revalidated(Revalidated::PreconditionFailed(h)) = &d else {
            panic!("{tag}: {d:?}")
        };
        assert!(h.as_map().get(CONTENT_LENGTH).is_none());
        assert!(h.as_map().get(ETAG).is_none());
    }
    // If-Match is evaluated before If-None-Match: 412, not 304.
    let both = Conditional {
        if_none_match: if_none_match(&current).if_none_match,
        ..if_match("\"other\"")
    };
    assert!(matches!(
        deliver(&pdf(10), &both, None),
        Delivery::Revalidated(Revalidated::PreconditionFailed(_))
    ));

    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let mut dated = pdf(10);
    dated.last_modified = Some(modified);
    let unmodified_since = |at: SystemTime| Conditional {
        if_unmodified_since: Some(IfUnmodifiedSince::from(at)),
        ..Conditional::default()
    };
    let older = unmodified_since(modified - Duration::from_secs(60));
    assert!(matches!(
        deliver(&dated, &older, None),
        Delivery::Revalidated(Revalidated::PreconditionFailed(_))
    ));
    assert!(matches!(
        deliver(&dated, &unmodified_since(modified), None),
        Delivery::Full(_)
    ));
    // Without a Last-Modified the header is ignored (RFC 9110 13.1.4).
    assert!(matches!(deliver(&pdf(10), &older, None), Delivery::Full(_)));
    // If-Match present: If-Unmodified-Since is not evaluated.
    let matched = Conditional {
        if_unmodified_since: older.if_unmodified_since,
        ..if_match(&current)
    };
    assert!(matches!(deliver(&dated, &matched, None), Delivery::Full(_)));
    assert_eq!(
        text(
            headers_of(&deliver(&pdf(10), &if_match("\"x\""), None)),
            X_CONTENT_TYPE_OPTIONS
        ),
        "nosniff"
    );
}
