//! Decode limits and effect cost bounds.

use image::metadata::Orientation;
use image::{DynamicImage, ImageFormat, RgbImage};
use liberty_core::Limits;
use liberty_image::compat::CompatPolicy;
use liberty_image::encode::SourceFormat;
use liberty_image::exec::{
    AssetMeta, ExecError, ExecOptions, HeaderErrorKind, MetadataIssues, Prepared, decode, prepare,
};
use liberty_image::params::TransformParams;
use liberty_image::plan::{PlanError, PlanLimits, Size, plan};

use crate::fixtures::{encoded, jpeg_with};

fn prepared(query: &str, meta: &AssetMeta, options: &ExecOptions) -> Result<Prepared, ExecError> {
    let params = TransformParams::parse(query).unwrap();
    prepare(&params, meta, None, options)
}

#[test]
fn exec_options_read_their_budgets_from_core_limits() {
    let options = ExecOptions::default();
    let image = Limits::DEFAULT.image;
    assert_eq!(options.max_input_pixels, image.max_input_pixels);
    assert_eq!(options.limits.max_effect_cost, image.max_effect_cost);
}

#[test]
fn blur_cost_does_not_grow_with_sigma() {
    // `fast_blur` is a sliding box blur: O(pixels) at any sigma, bounded by
    // the output size already, so no blur is weakened or refused, even
    // under a budget no sharpen fits.
    let params = TransformParams::parse("w=1000&blur=2000").unwrap();
    let source = Size::new(1000, 1000);
    let starved = PlanLimits {
        max_effect_cost: 1,
        ..PlanLimits::default()
    };
    for compat in [CompatPolicy::default(), CompatPolicy::strict()] {
        let plan = plan(&params, source, starved, &compat).unwrap();
        assert_eq!(plan.effects.blur, Some(2000));
        assert_eq!(plan.effects.cost(plan.resize), 0);
    }
}

#[test]
fn effect_cost_over_budget_is_a_plan_error() {
    // A refused effect reaches the request as a plan error (a client error:
    // 400, A10).
    let png = encoded(
        &DynamicImage::ImageRgb8(RgbImage::new(1000, 1000)),
        ImageFormat::Png,
    );
    let meta = AssetMeta::probe(&png).unwrap();
    let options = ExecOptions {
        limits: PlanLimits {
            max_effect_cost: 4_000_000,
            ..PlanLimits::default()
        },
        compat: CompatPolicy::strict(),
        ..ExecOptions::default()
    };
    assert!(matches!(
        prepared("w=1000&sharp=100", &meta, &options),
        Err(ExecError::Plan(PlanError::EffectTooCostly { .. }))
    ));
}

#[test]
fn sharpen_cost_over_budget_is_clamped_or_400() {
    let params = TransformParams::parse("w=1000&sharp=100").unwrap();
    let source = Size::new(1000, 1000);
    // sharp=100 is unsharp sigma 2.5, a kernel radius of 8.
    let limits = PlanLimits {
        max_effect_cost: 4_000_000,
        ..PlanLimits::default()
    };
    let lenient = plan(&params, source, limits, &CompatPolicy::default()).unwrap();
    // Radius 4 is the largest that fits: sigma ≤ 4/3, sharp ≤ 41.
    assert_eq!(lenient.effects.sharpen, Some(41));
    assert_eq!(
        plan(&params, source, limits, &CompatPolicy::strict()),
        Err(PlanError::EffectTooCostly {
            cost: 8_000_000,
            limit: 4_000_000,
        })
    );
    let starved = PlanLimits {
        max_effect_cost: 1,
        ..PlanLimits::default()
    };
    let dropped = plan(&params, source, starved, &CompatPolicy::default()).unwrap();
    assert_eq!(
        dropped.effects.sharpen, None,
        "no radius fits: the effect is dropped"
    );
}

#[test]
fn dpr_times_width_respects_plan_limits() {
    let source = Size::new(40_000, 20_000);
    for (query, limits) in [
        ("w=4000&dpr=5", PlanLimits::default()),
        ("w=2000&h=2000&fit=fill&dpr=5", PlanLimits::default()),
        (
            "w=1000&dpr=3",
            PlanLimits {
                max_dimension: 2000,
                max_pixels: 1_000_000,
                ..PlanLimits::default()
            },
        ),
    ] {
        let params = TransformParams::parse(query).unwrap();
        let plan = plan(&params, source, limits, &CompatPolicy::default()).unwrap();
        let canvas = plan.canvas;
        assert!(
            canvas.width <= limits.max_dimension && canvas.height <= limits.max_dimension,
            "{query}: {canvas:?} exceeds {}",
            limits.max_dimension
        );
        assert!(
            u64::from(canvas.width) * u64::from(canvas.height) <= limits.max_pixels,
            "{query}: {canvas:?} exceeds {} pixels",
            limits.max_pixels
        );
        assert!(
            plan.resize.width <= canvas.width && plan.resize.height <= canvas.height,
            "{query}"
        );
    }
}

#[test]
fn unreadable_header_is_typed() {
    let kind = |bytes: &[u8]| {
        let meta = AssetMeta::probe(bytes).unwrap();
        assert_eq!(meta.format, SourceFormat::Other);
        let reason = meta.unreadable_header.expect("the reason is kept");
        assert_ne!(reason.detail, "", "the codec message is kept");
        reason.kind
    };
    // SOI, then bytes that end before any frame header.
    assert_eq!(kind(b"\xFF\xD8\xFF\x00garbage"), HeaderErrorKind::Truncated);
    let png = encoded(
        &DynamicImage::ImageRgb8(RgbImage::new(4, 4)),
        ImageFormat::Png,
    );
    // Cut off inside the IHDR chunk.
    assert_eq!(kind(&png[..20]), HeaderErrorKind::Truncated);
    // IHDR with a wrong checksum.
    let mut corrupt = png.clone();
    corrupt[29] ^= 0xFF;
    assert_eq!(kind(&corrupt), HeaderErrorKind::Malformed);

    let jpeg = jpeg_with(&RgbImage::new(8, 8), None, None);
    assert_eq!(AssetMeta::probe(&jpeg).unwrap().unreadable_header, None);
}

#[test]
fn jpeg_exif_that_cannot_be_read_is_an_issue_and_upright() {
    let image = RgbImage::new(8, 8);
    let issues = |bytes: &[u8]| {
        let meta = AssetMeta::probe(bytes).unwrap();
        let decoded = decode(bytes, SourceFormat::Jpeg, 1, 1_000_000).unwrap();
        assert_eq!(decoded.issues, meta.issues, "probe and decode agree");
        (meta.issues, decoded.orientation)
    };
    let (bad_value, orientation) = issues(&jpeg_with(&image, None, Some(9)));
    let issue = bad_value.orientation.expect("an orientation of 9 is kept");
    assert_eq!(issue.kind, HeaderErrorKind::Malformed);
    assert!(issue.detail.contains('9'), "{}", issue.detail);
    assert_eq!(orientation, Orientation::NoTransforms);

    // An EXIF block whose first directory lies past its end.
    let mut broken = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut broken, 90);
    encoder
        .add_app_segment(1, b"Exif\0\0MM\0\x2a\xff\xff\xff\xff".to_vec())
        .unwrap();
    encoder
        .encode(image.as_raw(), 8, 8, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    let (broken, orientation) = issues(&broken);
    assert!(broken.orientation.is_some(), "{broken:?}");
    assert_eq!(orientation, Orientation::NoTransforms);

    for clean in [None, Some(6)] {
        let (none, _) = issues(&jpeg_with(&image, None, clean));
        assert_eq!(none, MetadataIssues::default(), "orientation {clean:?}");
    }
}
