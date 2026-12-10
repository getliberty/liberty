//! `Range` handling of asset responses (RFC 9110 section 14): single,
//! several, suffix, malformed and unsatisfiable ranges, and `If-Range`
//! interplay. Reference fixture: `range-file`.

use http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_SECURITY_POLICY, ETAG,
    VARY,
};
use liberty_assets::{ByteRange, Conditional, Delivery};

use super::serve_headers::{deliver, pdf, range, text};

#[test]
fn single_range_is_206_with_content_range() {
    let d = deliver(
        &pdf(1000),
        &Conditional::default(),
        Some(&range("bytes=10-19")),
    );
    let Delivery::Partial { headers, range } = &d else {
        panic!("{d:?}")
    };
    assert_eq!(*range, ByteRange::new(10, 20).expect("non-empty"));
    assert_eq!(text(headers.as_map(), CONTENT_RANGE), "bytes 10-19/1000");
    assert_eq!(text(headers.as_map(), CONTENT_LENGTH), "10");
    assert_eq!(text(headers.as_map(), ACCEPT_RANGES), "bytes");
}

#[test]
fn open_ended_suffix_and_oversized_ranges_clamp() {
    let cases = [
        ("bytes=990-", 990..1000),
        ("bytes=-10", 990..1000),
        ("bytes=-5000", 0..1000),
        ("bytes=900-5000", 900..1000),
        ("bytes=0-0", 0..1),
    ];
    for (header, want) in cases {
        let d = deliver(&pdf(1000), &Conditional::default(), Some(&range(header)));
        let Delivery::Partial { range, .. } = d else {
            panic!("{header}: {d:?}")
        };
        assert_eq!(
            (range.start(), range.end()),
            (want.start, want.end),
            "{header}"
        );
    }
}

#[test]
fn multiple_ranges_serve_full_200() {
    for header in [
        "bytes=0-9,20-29",
        "bytes=0-0,0-0,0-0",
        "bytes=0-9,5000-6000",
    ] {
        let d = deliver(&pdf(1000), &Conditional::default(), Some(&range(header)));
        let Delivery::Full(h) = &d else {
            panic!("{header}: {d:?}")
        };
        assert_eq!(text(h.as_map(), CONTENT_LENGTH), "1000", "{header}");
        assert!(h.as_map().get(CONTENT_RANGE).is_none(), "{header}");
    }
}

#[test]
fn a_thousand_ranges_are_one_full_response() {
    let header = format!("bytes={}", vec!["0-0"; 1000].join(","));
    let d = deliver(&pdf(10), &Conditional::default(), Some(&range(&header)));
    assert!(matches!(d, Delivery::Full(_)), "{d:?}");
}

#[test]
fn unsatisfiable_range_is_416_with_length() {
    for header in [
        "bytes=1000-",
        "bytes=2000-3000",
        "bytes=-0",
        "bytes=1000-1500,2000-",
    ] {
        let d = deliver(&pdf(1000), &Conditional::default(), Some(&range(header)));
        let Delivery::RangeNotSatisfiable { len, headers } = &d else {
            panic!("{header}: {d:?}")
        };
        assert_eq!(*len, 1000, "{header}");
        assert_eq!(
            text(headers.as_map(), CONTENT_RANGE),
            "bytes */1000",
            "{header}"
        );
        assert!(headers.as_map().get(CONTENT_SECURITY_POLICY).is_some());
        // Depends on the request's `Range`: no cache may keep it, and it
        // carries no validators.
        let map = headers.as_map();
        assert_eq!(text(map, CACHE_CONTROL), "no-store", "{header}");
        assert!(
            map.get(ETAG).is_none() && map.get(VARY).is_none(),
            "{header}"
        );
    }
}

#[test]
fn a_range_of_an_empty_body_is_416_but_a_suffix_is_200() {
    let d = deliver(&pdf(0), &Conditional::default(), Some(&range("bytes=0-")));
    assert!(
        matches!(d, Delivery::RangeNotSatisfiable { len: 0, .. }),
        "{d:?}"
    );
    // RFC 9110: a suffix longer than the (empty) body selects all of it.
    let d = deliver(&pdf(0), &Conditional::default(), Some(&range("bytes=-5")));
    let Delivery::Full(h) = &d else {
        panic!("{d:?}")
    };
    assert_eq!(text(h.as_map(), CONTENT_LENGTH), "0");
    let d = deliver(&pdf(0), &Conditional::default(), Some(&range("bytes=-0")));
    assert!(matches!(d, Delivery::RangeNotSatisfiable { .. }), "{d:?}");
}

#[test]
fn malformed_ranges_are_ignored() {
    for header in [
        "bytes=5-3",
        "bytes=a-b",
        "bytes=-",
        "bytes=,",
        "bytes=1-2-3",
        "bytes=0-9,x",
    ] {
        let d = deliver(&pdf(1000), &Conditional::default(), Some(&range(header)));
        assert!(matches!(d, Delivery::Full(_)), "{header}: {d:?}");
    }
}

#[test]
fn a_position_beyond_u64_is_past_the_end() {
    let d = deliver(
        &pdf(1000),
        &Conditional::default(),
        Some(&range("bytes=99999999999999999999999-")),
    );
    assert!(matches!(d, Delivery::RangeNotSatisfiable { .. }), "{d:?}");
}

/// Pins what `headers` 0.4.2 does and `serve/range.rs` deliberately does
/// not. When this fails, `headers` was
/// fixed: delete `range.rs`'s own evaluation and this test.
#[test]
fn headers_crate_range_behaviour_we_deviate_from_is_unchanged() {
    let suffix: Vec<_> = range("bytes=-5000").satisfiable_ranges(1000).collect();
    assert!(
        suffix.is_empty(),
        "headers now serves a long suffix: {suffix:?}"
    );
    let reversed: Vec<_> = range("bytes=5-3,0-1").satisfiable_ranges(1000).collect();
    assert_eq!(
        reversed.len(),
        2,
        "a reversed spec is passed through: {reversed:?}"
    );
    let garbage: Vec<_> = range("bytes=abc").satisfiable_ranges(1000).collect();
    assert_eq!(garbage.len(), 0);
}
