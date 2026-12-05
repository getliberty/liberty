//! `prepare` decides from headers alone; passthrough never decodes or copies.

use bytes::Bytes;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use liberty_core::Sha1Hex;
use liberty_image::encode::SourceFormat;
use liberty_image::exec::{Action, AssetMeta, ExecError, ExecOptions, Prepared, execute, prepare};
use liberty_image::params::TransformParams;
use liberty_image::plan::PlanLimits;

use crate::fixtures::{animated_gif, decoded, encoded, halves, run};
use crate::heif::build::Heif;

const SVG: &[u8] =
    b"<?xml version='1.0'?><svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'/>";

fn prepared(meta: &AssetMeta, query: &str, options: &ExecOptions) -> Prepared {
    let params = TransformParams::parse(query).unwrap();
    prepare(&params, meta, None, options).unwrap()
}

#[test]
fn svg_is_served_as_stored_for_pixel_params() {
    for query in [
        "",
        "w=100",
        "fm=png",
        "auto=format",
        "w=100&h=100&fit=crop&blur=20",
    ] {
        let out = run(SVG, query, Some("image/webp"));
        assert!(out.passthrough(), "{query}");
        assert_eq!(out.bytes, SVG, "{query}");
        assert!(!out.varies_on_accept(), "{query}");
    }
}

#[test]
fn undecodable_assets_pass_through_only_without_pixel_work() {
    let avif = Heif::still(*b"avif", *b"av01", 200, 100).bytes();
    let meta = AssetMeta::probe(&avif).unwrap();
    assert_eq!(meta.format, SourceFormat::Avif);
    let options = ExecOptions::default();
    for query in ["", "dl=x.avif", "auto=format", "w=200"] {
        assert_eq!(
            prepared(&meta, query, &options).action,
            Action::Passthrough,
            "{query}"
        );
    }
    let params = TransformParams::parse("w=100").unwrap();
    assert!(matches!(
        prepare(&params, &meta, None, &options),
        Err(ExecError::UnsupportedFormat)
    ));
}

#[test]
fn unreadable_headers_keep_their_reason() {
    // SOI followed by garbage: a JPEG by its magic bytes, without a frame header.
    let broken = b"\xFF\xD8\xFF\x00garbage".to_vec();
    let meta = AssetMeta::probe(&broken).unwrap();
    assert_eq!(meta.format, SourceFormat::Other);
    assert!(
        meta.unreadable_header
            .is_some_and(|reason| !reason.detail.is_empty())
    );
    let jpeg = crate::fixtures::jpeg_with(&image::RgbImage::new(8, 8), None, None);
    assert_eq!(AssetMeta::probe(&jpeg).unwrap().unreadable_header, None);
}

#[test]
fn animations_pass_through_unless_a_frame_is_requested() {
    let gif = animated_gif();
    for query in ["w=100", "auto=format", "w=10&fm=png"] {
        let out = run(&gif, query, Some("image/webp"));
        assert!(out.passthrough(), "{query}");
        assert_eq!(out.bytes, gif);
    }
    let first = run(&gif, "frame=1&w=4&fm=png", None);
    assert!(!first.passthrough());
    let pixels = decoded(&first);
    assert_eq!(pixels.get_pixel(1, 1).0[0], 0, "first frame is black");
    let strict = ExecOptions {
        compat: liberty_image::compat::CompatPolicy {
            animation: liberty_image::compat::Animation::FirstFrame,
            ..Default::default()
        },
        ..ExecOptions::default()
    };
    let meta = AssetMeta::probe(&gif).unwrap();
    assert!(meta.animated);
    assert!(matches!(
        prepared(&meta, "w=2", &strict).action,
        Action::Render { .. }
    ));
}

#[test]
fn json_is_answered_from_headers() {
    let png = encoded(&halves(), ImageFormat::Png);
    let meta = AssetMeta::probe(&png).unwrap();
    let json = prepared(&meta, "fm=json&w=10", &ExecOptions::default());
    let Action::Describe(body) = &json.action else {
        panic!("{:?}", json.action);
    };
    let value: serde_json::Value = serde_json::from_slice(body).unwrap();
    assert_eq!(value["PixelWidth"], 200);
    assert_eq!(value["Content-Length"], png.len().to_string());
    // Executing does not need real bytes.
    let out = execute(&Bytes::new(), &json).unwrap();
    assert_eq!(out, *body);
}

#[test]
fn passthrough_returns_the_stored_buffer_without_copying() {
    let source = Bytes::from(encoded(&halves(), ImageFormat::Jpeg));
    let meta = AssetMeta::probe(&source).unwrap();
    let identity = prepared(&meta, "w=200&v=2", &ExecOptions::default());
    assert_eq!(identity.action, Action::Passthrough);
    let out = execute(&source, &identity).unwrap();
    assert_eq!(out.as_ptr(), source.as_ptr());
}

#[test]
fn cache_keys_identify_outputs() {
    let png = encoded(&halves(), ImageFormat::Png);
    let meta = AssetMeta::probe(&png).unwrap();
    let options = ExecOptions::default();
    let key = |query: &str, hash: u8, options: &ExecOptions| {
        prepared(&meta, query, options).cache_key(&Sha1Hex::from_bytes([hash; 20]))
    };
    let base = key("w=100&h=40&fit=crop", 0xa, &options);
    assert_eq!(base, key("fit=crop&h=40&w=100&v=7", 0xa, &options));
    assert_eq!(base, key("w=100.2&h=40&fit=crop", 0xa, &options));
    assert_ne!(base, key("w=100&h=40&fit=crop", 0xb, &options));
    assert_eq!(
        base,
        key("w=100&h=40&fit=crop&q=50", 0xa, &options),
        "PNG has no quality"
    );
    let jpeg = key("w=100&h=40&fit=crop&fm=jpg", 0xa, &options);
    assert_ne!(jpeg, key("w=100&h=40&fit=crop&fm=jpg&q=50", 0xa, &options));
    assert_ne!(base, key("w=100&h=40&fit=crop&fm=webp", 0xa, &options));
    let limited = ExecOptions {
        limits: PlanLimits {
            max_pixels: 1_000_000,
            ..PlanLimits::default()
        },
        ..options
    };
    assert_ne!(base, key("w=100&h=40&fit=crop", 0xa, &limited));
}

#[test]
fn jpeg_plans_expose_decode_shrink() {
    let photo = DynamicImage::ImageRgb8(RgbImage::from_pixel(1600, 800, Rgb([10, 20, 30])));
    let meta = AssetMeta::probe(&encoded(&photo, ImageFormat::Jpeg)).unwrap();
    let options = ExecOptions::default();
    let shrink = |query| match prepared(&meta, query, &options).action {
        Action::Render { shrink, .. } => shrink,
        other => panic!("{other:?}"),
    };
    assert_eq!(shrink("w=200"), 8);
    assert_eq!(shrink("w=300"), 4);
    assert_eq!(shrink("w=800"), 2);
    assert_eq!(shrink("w=801"), 1);
    assert_eq!(shrink("w=100&h=100&fit=crop"), 8);
    assert_eq!(shrink("rect=0,0,400,400&w=100"), 4);
}
