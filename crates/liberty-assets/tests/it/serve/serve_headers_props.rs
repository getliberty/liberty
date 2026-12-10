//! Property tests of the serving primitives: any name yields a safe
//! `Content-Disposition`, and any `Range` yields a body that exists.

use headers::{HeaderMapExt, Range};
use http::HeaderMap;
use http::header::{CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE};
use liberty_assets::{
    Conditional, ContentSource, Delivery, Naming, Negotiation, Representation, ServePolicy,
    original_etag,
};
use liberty_core::Sha1Hex;
use liberty_image::params::Download;
use liberty_store::AssetAccess;
use proptest::prelude::*;

use super::serve_headers::{SHA1, headers_of, public};

pub(super) fn disposition(naming: Naming<'_>, content: ContentSource<'_>) -> Option<String> {
    let r = Representation {
        content,
        etag: original_etag(&SHA1.parse().unwrap()),
        last_modified: None,
        len: 1,
        negotiation: Negotiation::Fixed,
        naming,
    };
    let d = public().deliver(&Conditional::default(), None, &r).unwrap();
    headers_of(&d)
        .get(CONTENT_DISPOSITION)
        .map(|v| v.to_str().unwrap().to_owned())
}

const PDF: ContentSource<'static> = ContentSource::Declared("application/pdf");

#[test]
fn dl_sets_attachment_with_rfc5987_filename() {
    let named = Download::Named("Jaarverslag 2024 – é.pdf".to_owned());
    let got = disposition(
        Naming {
            download: Some(&named),
            ..Naming::default()
        },
        PDF,
    )
    .unwrap();
    assert_eq!(
        got,
        "attachment; filename=\"Jaarverslag 2024 _ _.pdf\"; \
         filename*=UTF-8''Jaarverslag%202024%20%E2%80%93%20%C3%A9.pdf"
    );
}

#[test]
fn dl_empty_uses_original_filename() {
    let bare = Download::Original;
    let got = disposition(
        Naming {
            download: Some(&bare),
            original: Some("report.pdf"),
            vanity: Some("v.pdf"),
        },
        PDF,
    )
    .unwrap();
    assert_eq!(
        got,
        "attachment; filename=\"report.pdf\"; filename*=UTF-8''report.pdf"
    );
    // No original name on record: the vanity name, then a bare attachment.
    let got = disposition(
        Naming {
            download: Some(&bare),
            vanity: Some("v.pdf"),
            original: None,
        },
        PDF,
    );
    assert_eq!(
        got.unwrap(),
        "attachment; filename=\"v.pdf\"; filename*=UTF-8''v.pdf"
    );
    let got = disposition(
        Naming {
            download: Some(&bare),
            ..Naming::default()
        },
        PDF,
    );
    assert_eq!(got.unwrap(), "attachment");
}

#[test]
fn a_vanity_name_alone_stays_inline() {
    let got = disposition(
        Naming {
            vanity: Some("cv.pdf"),
            ..Naming::default()
        },
        PDF,
    )
    .unwrap();
    assert_eq!(got, "inline; filename=\"cv.pdf\"; filename*=UTF-8''cv.pdf");
    assert_eq!(disposition(Naming::default(), PDF), None);
}

#[test]
fn a_long_name_keeps_its_extension() {
    let long = format!("{}.pdf", "ä".repeat(500));
    let named = Download::Named(long);
    let got = disposition(
        Naming {
            download: Some(&named),
            ..Naming::default()
        },
        PDF,
    )
    .unwrap();
    assert!(got.contains(".pdf\""), "{got}");
    assert_eq!(got.matches(".pdf").count(), 2, "{got}");
    let no_ext = Download::Named("x".repeat(500));
    let got = disposition(
        Naming {
            download: Some(&no_ext),
            ..Naming::default()
        },
        PDF,
    )
    .unwrap();
    assert!(got.len() < 500, "{}", got.len());
}

#[test]
fn dangerous_names_never_break_the_header() {
    for name in [
        "a\r\nSet-Cookie: x=1",
        "a\"; filename=\"b",
        "../../etc/passwd",
        "..\\..\\x",
        "a\u{0}b",
        "\u{202E}fdp.exe",
        "...",
        "   ",
        "",
    ] {
        let named = Download::Named(name.to_owned());
        let got = disposition(
            Naming {
                download: Some(&named),
                ..Naming::default()
            },
            PDF,
        )
        .unwrap();
        assert!(!got.contains(['\r', '\n', '\0', '/']), "{name:?}: {got}");
        assert!(!got.contains("..\\"), "{name:?}: {got}");
        assert!(got.starts_with("attachment"), "{name:?}: {got}");
    }
}

fn deliver(naming: Naming<'_>, len: u64, range: Option<&Range>) -> Delivery {
    let rep = Representation {
        content: ContentSource::Declared("application/pdf"),
        etag: original_etag(&Sha1Hex::from_bytes([0xab; 20])),
        last_modified: None,
        len,
        negotiation: Negotiation::Fixed,
        naming,
    };
    ServePolicy::new(AssetAccess::Public)
        .deliver(&Conditional::default(), range, &rep)
        .unwrap()
}

/// The `filename="…"` parameter's content, found the way a parser would:
/// up to the first quote not preceded by a backslash.
fn quoted_filename(header: &str) -> &str {
    let start = header.find("filename=\"").unwrap() + "filename=\"".len();
    let rest = &header[start..];
    let mut escaped = false;
    for (index, c) in rest.char_indices() {
        match (escaped, c) {
            (true, _) => escaped = false,
            (false, '\\') => escaped = true,
            (false, '"') => return &rest[..index],
            _ => {}
        }
    }
    panic!("unterminated quote in {header}")
}

fn range_header(text: &str) -> Option<Range> {
    let mut map = HeaderMap::new();
    map.insert(http::header::RANGE, text.parse().ok()?);
    map.typed_get()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4_000))]

    /// Any Unicode name, through `dl=`, the vanity segment or the stored
    /// name, leaves a one-line header with the quote closed where we closed
    /// it and nothing after it that a parser could take for a parameter.
    #[test]
    fn disposition_never_contains_crlf_or_unescaped_quote(
        name in any::<String>(),
        which in 0_u8..3,
    ) {
        let download = Download::Named(name.clone());
        let naming = match which {
            0 => Naming { download: Some(&download), ..Naming::default() },
            1 => Naming { vanity: Some(&name), ..Naming::default() },
            _ => Naming { original: Some(&name), download: Some(&Download::Original), vanity: None },
        };
        let delivery = deliver(naming, 1, None);
        let Delivery::Full(headers) = delivery else { panic!("{delivery:?}") };
        let Some(value) = headers.as_map().get(CONTENT_DISPOSITION) else {
            // Only a name that is empty after cleaning may leave no header, and
            // then only for an inline response (`vanity`, which is not a dl).
            prop_assert!(which == 1);
            return Ok(());
        };
        let value = value.to_str().unwrap();
        prop_assert!(!value.contains(['\r', '\n']), "{value:?}");
        prop_assert!(!value.chars().any(char::is_control), "{value:?}");
        prop_assert!(value.is_ascii(), "{value:?}");
        if value.contains("filename=") {
            let inner = quoted_filename(value);
            prop_assert!(!inner.contains(['"', '\\', '%', '/']), "{value:?}");
            let after = &value[value.find("filename=\"").unwrap() + 10 + inner.len() + 1..];
            prop_assert!(after.starts_with("; filename*=UTF-8''"), "{value:?}");
            prop_assert!(!after["; filename*=UTF-8''".len()..].contains(['"', ';', ' ', '\'']), "{value:?}");
        }
    }

    /// Whatever `Range` says, the answer is the whole body, bytes inside
    /// it, or 416, and a 206's headers agree with the bytes chosen.
    #[test]
    fn range_answers_stay_inside_the_body(
        len in 0_u64..10_000,
        specs in proptest::collection::vec(("[0-9]{0,6}", "[0-9]{0,6}"), 1..4),
    ) {
        let text = format!(
            "bytes={}",
            specs.iter().map(|(a, b)| format!("{a}-{b}")).collect::<Vec<_>>().join(",")
        );
        let Some(range) = range_header(&text) else { return Ok(()) };
        match deliver(Naming::default(), len, Some(&range)) {
            Delivery::Full(h) => {
                let advertised = h.as_map().get(CONTENT_LENGTH).unwrap().to_str().unwrap().to_owned();
                prop_assert_eq!(advertised, len.to_string());
            }
            Delivery::Partial { headers, range } => {
                prop_assert!(range.start() < range.end() && range.end() <= len);
                prop_assert_eq!(
                    headers.as_map().get(CONTENT_LENGTH).unwrap().to_str().unwrap(),
                    (range.end() - range.start()).to_string()
                );
                prop_assert_eq!(
                    headers.as_map().get(CONTENT_RANGE).unwrap().to_str().unwrap(),
                    format!("bytes {}-{}/{len}", range.start(), range.end() - 1)
                );
            }
            Delivery::RangeNotSatisfiable { len: got, .. } => prop_assert_eq!(got, len),
            Delivery::Revalidated(answer) => prop_assert!(false, "no conditional was sent: {answer:?}"),
        }
    }

    /// A single valid spec inside the body is always honoured exactly.
    #[test]
    fn a_single_in_bounds_range_is_served_exactly(
        len in 1_u64..100_000,
        a in 0_u64..100_000,
        b in 0_u64..100_000,
    ) {
        let (start, end) = (a.min(b) % len, a.max(b) % len);
        let (start, end) = (start.min(end), start.max(end));
        let range = range_header(&format!("bytes={start}-{end}")).unwrap();
        let delivery = deliver(Naming::default(), len, Some(&range));
        let Delivery::Partial { range, .. } = delivery else { panic!("{delivery:?}") };
        prop_assert_eq!((range.start(), range.end()), (start, end + 1));
    }
}
