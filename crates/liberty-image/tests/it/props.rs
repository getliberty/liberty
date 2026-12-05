//! Property tests: parsing never panics; plans always respect their bounds.

use liberty_image::compat::CompatPolicy;
use liberty_image::params::{Fit, TransformParams};
use liberty_image::plan::{PlanLimits, Size, WindowPosition, plan};
use proptest::prelude::*;

const KEYS: &[&str] = &[
    "w", "h", "rect", "fit", "crop", "fp-x", "fp-y", "auto", "fm", "q", "dpr", "bg", "blur",
    "sharp", "flip", "or", "invert", "sat", "pad", "dl", "frame", "cs", "min-w", "max-w", "min-h",
    "max-h",
];

fn known_pair() -> impl Strategy<Value = String> {
    (prop::sample::select(KEYS), "[-0-9a-z.,%#]{0,12}").prop_map(|(k, v)| format!("{k}={v}"))
}

/// Only a panic fails the `never_panics` properties: either outcome is fine,
/// but an error must still say what went wrong.
fn settled<T, E: std::fmt::Display>(outcome: Result<T, E>) {
    if let Err(error) = outcome {
        assert!(!error.to_string().is_empty(), "an error without a message");
    }
}

proptest! {
    #[test]
    fn parsing_arbitrary_strings_never_panics(query in ".{0,200}") {
        settled(TransformParams::parse(&query));
    }

    #[test]
    fn parsing_known_keys_with_junk_never_panics(pairs in prop::collection::vec(known_pair(), 0..8)) {
        settled(TransformParams::parse(&pairs.join("&")));
    }
}

/// A valid query built from well-formed values.
fn valid_query() -> impl Strategy<Value = (String, bool)> {
    let fit =
        prop::sample::select(&["", "clip", "crop", "fill", "fillmax", "max", "scale", "min"][..]);
    let crop =
        prop::sample::select(&["", "center", "top", "bottom,right", "focalpoint", "entropy"][..]);
    let rotation = prop::sample::select(&["0", "90", "180", "270"][..]);
    (
        (
            prop::option::of(1u32..30_000),
            prop::option::of(1u32..30_000),
            fit,
            crop,
        ),
        (
            prop::option::of(
                (1u32..=5_000_000).prop_map(|m| format!("{}.{:06}", m / 1_000_000, m % 1_000_000)),
            ),
            prop::option::of(0u32..=10_000),
            rotation,
            prop::option::of((0u32..30_000, 0u32..30_000, 1u32..30_000, 1u32..30_000)),
        ),
        (
            prop::option::of(1u32..20_000),
            prop::option::of(1u32..20_000),
            0u32..=1_000_000,
            0u32..=1_000_000,
        ),
    )
        .prop_map(
            |((w, h, fit, crop), (dpr, pad, or, rect), (min_w, max_w, fx, fy))| {
                let mut parts = vec![
                    format!("or={or}"),
                    format!("fp-x=0.{fx:06}"),
                    format!("fp-y=0.{fy:06}"),
                ];
                parts.extend(w.map(|w| format!("w={w}")));
                parts.extend(h.map(|h| format!("h={h}")));
                if !fit.is_empty() {
                    parts.push(format!("fit={fit}"));
                }
                if !crop.is_empty() {
                    parts.push(format!("crop={crop}"));
                }
                let plain = dpr.is_none() && pad.is_none();
                parts.extend(dpr.map(|d| format!("dpr={d}")));
                parts.extend(pad.map(|p| format!("pad={p}")));
                parts.extend(rect.map(|(l, t, rw, rh)| format!("rect={l},{t},{rw},{rh}")));
                if let (Some(a), Some(b)) = (min_w, max_w) {
                    parts.push(format!("min-w={}&max-w={}", a.min(b), a.max(b)));
                }
                (
                    parts
                        .join("&")
                        .replace("fp-x=0.1000000", "fp-x=1")
                        .replace("fp-y=0.1000000", "fp-y=1"),
                    plain,
                )
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn plans_respect_bounds(
        (query, plain) in valid_query(),
        source_w in 1u32..20_000,
        source_h in 1u32..20_000,
        max_dimension in prop::sample::select(&[64u32, 1000, 8192][..]),
        max_pixels in prop::sample::select(&[4_000u64, 1_000_000, 50_000_000][..]),
    ) {
        let params = TransformParams::parse(&query).unwrap();
        let limits = PlanLimits { max_dimension, max_pixels, ..PlanLimits::default() };
        let Ok(p) = plan(&params, Size::new(source_w, source_h), limits, &CompatPolicy::default()) else {
            // Only a rect outside the image may fail.
            prop_assert!(params.rect.is_some());
            return Ok(());
        };
        let (canvas, resize) = (p.canvas, p.resize);
        prop_assert!(canvas.width <= max_dimension && canvas.height <= max_dimension, "{query}: {p:?}");
        prop_assert!(resize.width >= 1 && resize.height >= 1);
        prop_assert!(u64::from(canvas.width) * u64::from(canvas.height) <= max_pixels, "{query}: {p:?}");
        let content = p.window.map_or(p.oriented_size(), |w| w.size);
        let shrink = p.max_shrink();
        prop_assert!(resize.width * shrink <= content.width.max(resize.width) && resize.height * shrink <= content.height.max(resize.height), "{query}: {p:?}");
        prop_assert!(u64::from(p.offset.x) + u64::from(resize.width) <= u64::from(canvas.width), "{query}: {p:?}");
        prop_assert!(u64::from(p.offset.y) + u64::from(resize.height) <= u64::from(canvas.height), "{query}: {p:?}");
        prop_assert!(u64::from(p.source.left) + u64::from(p.source.width) <= u64::from(source_w));
        prop_assert!(u64::from(p.source.top) + u64::from(p.source.height) <= u64::from(source_h));

        let oriented = p.oriented_size();
        if let Some(window) = p.window {
            prop_assert!(window.size.width <= oriented.width && window.size.height <= oriented.height);
            if let WindowPosition::At(at) = window.position {
                prop_assert!(at.x + window.size.width <= oriented.width, "{query}: {p:?}");
                prop_assert!(at.y + window.size.height <= oriented.height, "{query}: {p:?}");
            }
        }

        let fit = params.fit.unwrap_or_default();
        if matches!(fit, Fit::Max | Fit::FillMax | Fit::Min) {
            prop_assert!(resize.width <= oriented.width && resize.height <= oriented.height, "{query}: {p:?}");
        }
        if let (true, Some(w), Some(h)) = (plain, params.width, params.height) {
                if !matches!(fit, Fit::Crop) {
                    prop_assert!(resize.width <= w && resize.height <= h, "{query}: {p:?}");
                }
                if matches!(fit, Fit::Crop | Fit::Scale | Fit::Fill | Fit::FillMax) && w <= max_dimension && h <= max_dimension && u64::from(w) * u64::from(h) <= max_pixels && params.min_width.is_none() {
                    prop_assert_eq!((canvas.width, canvas.height), (w, h), "{}", query);
                }
        }
    }
}
