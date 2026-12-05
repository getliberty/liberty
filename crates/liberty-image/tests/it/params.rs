//! Table tests for query-string parsing, including the URLs `@sanity/image-url` emits.

use liberty_image::compat::CompatPolicy;
use liberty_image::encode::OutputFormat;
use liberty_image::params::{
    Crop, Decimal, Download, Fit, Flip, HorizontalEdge, ParamError, Rect, Rgba, Rotation,
    TransformParams, VerticalEdge,
};

fn parse(query: &str) -> TransformParams {
    TransformParams::parse(query).unwrap_or_else(|e| panic!("{query}: {e}"))
}

#[test]
fn empty_query_is_default() {
    assert_eq!(parse(""), TransformParams::default());
    assert_eq!(parse("?"), TransformParams::default());
}

#[test]
fn image_url_builder_output_parses() {
    // Shapes emitted by @sanity/image-url's specToImageUrl (rect, bg, fp, flip, mapped params).
    let p = parse(
        "rect=10,20,300,400&bg=fff&fp-x=0.3&fp-y=0.7&flip=hv&w=300&h=200&fm=webp&dl=photo.jpg\
         &blur=50&sharp=30&invert=true&or=90&min-h=10&max-h=900&min-w=10&max-w=900&q=80\
         &fit=crop&crop=focalpoint&sat=-100&auto=format&dpr=2&pad=4&frame=1",
    );
    assert_eq!(
        p.rect,
        Some(Rect {
            left: 10,
            top: 20,
            width: 300,
            height: 400
        })
    );
    assert_eq!(p.background, Some(Rgba::WHITE));
    assert_eq!(p.focal_x, Some(Decimal::from_micros(300_000)));
    assert_eq!(p.focal_y, Some(Decimal::from_micros(700_000)));
    assert_eq!(
        p.flip,
        Flip {
            horizontal: true,
            vertical: true
        }
    );
    assert_eq!((p.width, p.height), (Some(300), Some(200)));
    assert_eq!(p.format, Some(OutputFormat::Webp));
    assert_eq!(p.download, Some(Download::Named("photo.jpg".into())));
    assert_eq!((p.blur, p.sharpen, p.invert), (Some(50), Some(30), true));
    assert_eq!(p.rotation, Rotation::Cw90);
    assert_eq!((p.min_height, p.max_height), (Some(10), Some(900)));
    assert_eq!((p.min_width, p.max_width), (Some(10), Some(900)));
    assert_eq!(p.quality, Some(80));
    assert_eq!(p.fit, Some(Fit::Crop));
    assert_eq!(p.crop, Some(Crop::FocalPoint));
    assert_eq!(p.saturation, Some(-100));
    assert!(p.auto_format);
    assert_eq!(p.dpr, Some(Decimal::from_micros(2_000_000)));
    assert_eq!((p.pad, p.frame), (Some(4), Some(1)));
}

#[test]
fn every_fit_and_crop_value() {
    let fits = [
        ("clip", Fit::Clip),
        ("crop", Fit::Crop),
        ("fill", Fit::Fill),
        ("fillmax", Fit::FillMax),
        ("max", Fit::Max),
        ("scale", Fit::Scale),
        ("min", Fit::Min),
    ];
    for (value, fit) in fits {
        assert_eq!(parse(&format!("fit={value}")).fit, Some(fit));
    }
    let edges = |h, v| Crop::Edges {
        horizontal: h,
        vertical: v,
    };
    let crops = [
        ("top", edges(None, Some(VerticalEdge::Top))),
        ("bottom", edges(None, Some(VerticalEdge::Bottom))),
        ("left", edges(Some(HorizontalEdge::Left), None)),
        ("right", edges(Some(HorizontalEdge::Right), None)),
        (
            "top%2Cleft",
            edges(Some(HorizontalEdge::Left), Some(VerticalEdge::Top)),
        ),
        (
            "bottom,right",
            edges(Some(HorizontalEdge::Right), Some(VerticalEdge::Bottom)),
        ),
        ("center", Crop::Center),
        ("focalpoint", Crop::FocalPoint),
        ("entropy", Crop::Entropy),
    ];
    for (value, crop) in crops {
        assert_eq!(parse(&format!("crop={value}")).crop, Some(crop), "{value}");
    }
}

#[test]
fn formats_and_booleans() {
    assert_eq!(
        parse("fm=jpg").format,
        Some(OutputFormat::Jpeg { progressive: false })
    );
    assert_eq!(
        parse("fm=pjpg").format,
        Some(OutputFormat::Jpeg { progressive: true })
    );
    assert_eq!(parse("fm=png").format, Some(OutputFormat::Png));
    assert_eq!(parse("fm=avif").format, Some(OutputFormat::Avif));
    assert_eq!(parse("fm=json").format, Some(OutputFormat::Json));
    assert!(parse("invert").invert);
    assert!(parse("invert=1").invert);
    assert!(!parse("invert=false").invert);
    assert_eq!(parse("dl=").download, Some(Download::Original));
    assert_eq!(parse("bg=%2380ff0000").background.map(|c| c.a), Some(0x80));
}

#[test]
fn unknown_parameters_are_ignored() {
    assert_eq!(parse("v=123&utm_source=x&w=10").width, Some(10));
}

fn strict(query: &str) -> Result<TransformParams, ParamError> {
    TransformParams::parse_with(query, &CompatPolicy::strict())
}

#[test]
fn strict_policy_rejects_out_of_range_numbers() {
    let cases: &[(&str, &str)] = &[
        ("w=0", "w"),
        ("w=-5", "w"),
        ("h=100001", "h"),
        ("q=101", "q"),
        ("blur=0", "blur"),
        ("blur=2001", "blur"),
        ("sharp=0", "sharp"),
        ("sharp=101", "sharp"),
        ("dpr=0", "dpr"),
        ("dpr=5.5", "dpr"),
        ("dpr=-1", "dpr"),
        ("fp-x=1.1", "fp-x"),
        ("fp-y=-0.1", "fp-y"),
        ("sat=-101", "sat"),
        ("pad=10001", "pad"),
        ("frame=2", "frame"),
    ];
    for (query, param) in cases {
        match strict(query) {
            Err(ParamError::OutOfRange { param: got, .. }) => assert_eq!(got, *param, "{query}"),
            other => panic!("{query}: expected OutOfRange, got {other:?}"),
        }
    }
}

/// Fixture `cdn-focal-point` (hosted CDN): `fp-x`/`fp-y` outside 0..1 are
/// refused, while the other out-of-range numbers keep following the policy.
#[test]
fn focal_point_out_of_range_is_refused_under_the_served_policy() {
    for (query, param, min, max) in [
        ("fp-x=10&fp-y=20", "fp-x", "0", "1"),
        ("fp-y=1.5", "fp-y", "0", "1"),
        ("fp-x=-0.1", "fp-x", "0", "1"),
    ] {
        match TransformParams::parse(query) {
            Err(ParamError::OutOfRange {
                param: got,
                min: lower,
                max: upper,
                ..
            }) => assert_eq!(
                (got, lower.as_str(), upper.as_str()),
                (param, min, max),
                "{query}"
            ),
            other => panic!("{query}: expected OutOfRange, got {other:?}"),
        }
    }
    assert_eq!(parse("fp-x=1&fp-y=0").focal_x, Some(Decimal::ONE));
    assert_eq!(parse("q=101"), parse("q=100"), "other numbers still clamp");
}

#[test]
fn range_text_comes_from_the_table() {
    let error = strict("q=101").unwrap_err();
    assert_eq!(
        error.to_string(),
        "value `101` for parameter `q` is out of range: expected an integer from 0 to 100"
    );
    let error = strict("w=100001").unwrap_err();
    assert!(error.to_string().ends_with("an integer from 1 to 100000"));
}

#[test]
fn strict_policy_rejects_malformed_values() {
    let cases: &[(&str, &str)] = &[
        ("w=10.5", "w"),
        ("w=1e2", "w"),
        ("w=abc", "w"),
        ("w=", "w"),
        ("or=45", "or"),
        ("flip=x", "flip"),
        ("fit=cover", "fit"),
        ("crop=faces", "crop"),
        ("fm=gif", "fm"),
        ("auto=compress", "auto"),
        ("bg=12345", "bg"),
        ("invert=yes", "invert"),
        ("rect=0,0,0,0", "rect"),
        ("cs=lab", "cs"),
    ];
    for (query, param) in cases {
        match strict(query) {
            Err(ParamError::InvalidValue { param: got, .. }) => assert_eq!(got, *param, "{query}"),
            other => panic!("{query}: expected InvalidValue, got {other:?}"),
        }
    }
}

#[test]
fn strict_policy_rejects_duplicates_conflicts_and_unsupported() {
    assert_eq!(strict("w=1&w=2"), Err(ParamError::Duplicate("w".into())));
    assert!(matches!(
        strict("min-w=10&max-w=5"),
        Err(ParamError::Conflict(_))
    ));
    assert!(matches!(
        strict("min-h=10&max-h=5"),
        Err(ParamError::Conflict(_))
    ));
    assert!(matches!(
        strict("cs=cmyk"),
        Err(ParamError::Unsupported { param: "cs", .. })
    ));
}

#[test]
fn bad_percent_escapes_stay_literal_values() {
    // form_urlencoded keeps `%G0` as text; the value is then invalid for `w`.
    assert!(matches!(
        strict("w=%G0"),
        Err(ParamError::InvalidValue { param: "w", .. })
    ));
    assert_eq!(parse("w=%G0&h=5"), parse("h=5"));
    assert_eq!(
        parse("dl=a%20b+c").download,
        Some(Download::Named("a b c".into()))
    );
}

#[test]
fn default_policy_is_lenient() {
    // Each row: query, the same request written canonically.
    let cases: &[(&str, &str)] = &[
        ("w=300.5", "w=301"),
        ("w=300.49", "w=300"),
        ("h=1e2", "h=100"),
        ("w=100&w=200", "w=200"),
        (
            "min-w=500&max-w=300&fit=crop",
            "min-w=300&max-w=300&fit=crop",
        ),
        ("q=101", "q=100"),
        ("q=-3", "q=0"),
        ("blur=0", ""),
        ("blur=2.5", "blur=3"),
        ("blur=5000", "blur=2000"),
        ("w=0", ""),
        ("w=-5", ""),
        ("h=200000", "h=100000"),
        ("dpr=0", ""),
        ("dpr=9", "dpr=5"),
        ("fp-x=1e-7&fp-y=1", "fp-x=0&fp-y=1"),
        ("sat=-150", "sat=-100"),
        ("pad=0", ""),
        ("pad=20000", "pad=10000"),
        ("frame=2", "frame=1"),
        ("fit=bogus&w=10", "w=10"),
        ("auto=compress", ""),
        ("auto=compress,format", "auto=format"),
        ("w=abc&h=10", "h=10"),
        ("cs=cmyk", ""),
    ];
    for (query, canonical) in cases {
        assert_eq!(parse(query), parse(canonical), "{query}");
    }
}

#[test]
fn from_pairs_accepts_decoded_input() {
    let p = TransformParams::from_pairs([("w", "100"), ("auto", "format")]).unwrap();
    assert_eq!(p.width, Some(100));
    assert!(p.auto_format);
}
