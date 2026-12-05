//! End-to-end golden tests: fixture bytes → transform → decoded pixels.

use image::ImageFormat;
use liberty_image::exec::{Action, ExecError, ExecOptions, encode};
use liberty_image::params::TransformParams;

use crate::fixtures::{
    BLUE, RED, assert_near, decoded, encoded, flat_then_noisy, halves, jpeg_with_orientation_6,
    run, transparent_with_square, try_run,
};

const WHITE: [u8; 3] = [255, 255, 255];

#[test]
fn empty_query_passes_source_through() {
    let png = encoded(&halves(), ImageFormat::Png);
    let out = run(&png, "", None);
    assert!(out.passthrough());
    assert_eq!(out.bytes, png);
}

#[test]
fn width_scales_and_keeps_layout() {
    let png = encoded(&halves(), ImageFormat::Png);
    let out = run(&png, "w=100", None);
    assert_eq!((out.size(), out.content_type()), ((100, 50), "image/png"));
    let pixels = decoded(&out);
    assert_near(&pixels, 10, 25, RED, 2);
    assert_near(&pixels, 90, 25, BLUE, 2);
}

#[test]
fn crop_right_keeps_only_the_right_half() {
    let png = encoded(&halves(), ImageFormat::Png);
    let pixels = decoded(&run(&png, "w=50&h=50&fit=crop&crop=right", None));
    assert_near(&pixels, 0, 0, BLUE, 2);
    assert_near(&pixels, 49, 49, BLUE, 2);
}

#[test]
fn rect_selects_source_region() {
    let png = encoded(&halves(), ImageFormat::Png);
    let out = run(&png, "rect=100,0,100,100", None);
    assert_eq!(out.size(), (100, 100));
    let pixels = decoded(&out);
    assert_near(&pixels, 0, 0, BLUE, 0);
}

#[test]
fn flip_and_rotation() {
    let png = encoded(&halves(), ImageFormat::Png);
    let flipped = decoded(&run(&png, "flip=h", None));
    assert_near(&flipped, 10, 50, BLUE, 0);
    let rotated = run(&png, "or=90", None);
    assert_eq!(rotated.size(), (100, 200));
    let rotated = decoded(&rotated);
    assert_near(&rotated, 50, 10, RED, 0);
    assert_near(&rotated, 50, 190, BLUE, 0);
}

#[test]
fn fill_pads_with_background() {
    let png = encoded(&halves(), ImageFormat::Png);
    let out = run(&png, "w=200&h=200&fit=fill&bg=00ff00", None);
    assert_eq!(out.size(), (200, 200));
    let pixels = decoded(&out);
    assert_near(&pixels, 100, 5, [0, 255, 0], 0);
    assert_near(&pixels, 10, 100, RED, 2);
    assert_near(&pixels, 190, 100, BLUE, 2);
}

#[test]
fn transparency_flattens_to_white_for_jpeg_and_bg_otherwise() {
    let png = encoded(&transparent_with_square(), ImageFormat::Png);
    let jpeg = run(&png, "fm=jpg", None);
    assert_eq!(jpeg.content_type(), "image/jpeg");
    let pixels = decoded(&jpeg);
    assert_near(&pixels, 2, 2, WHITE, 3);
    assert_near(&pixels, 32, 32, RED, 12);

    let png_out = decoded(&run(&png, "bg=0000ff", None));
    assert_near(&png_out, 2, 2, [0, 0, 255], 0);
    assert_eq!(png_out.get_pixel(2, 2).0[3], 255);

    let kept = decoded(&run(&png, "w=32", None));
    assert_eq!(kept.get_pixel(1, 1).0[3], 0, "PNG keeps transparency");
}

#[test]
fn auto_format_negotiates_webp() {
    let jpeg = encoded(&halves(), ImageFormat::Jpeg);
    let chrome = "image/avif,image/webp,image/apng,image/*,*/*;q=0.8";
    let out = run(&jpeg, "w=100&auto=format", Some(chrome));
    assert_eq!(out.content_type(), "image/webp");
    assert!(out.varies_on_accept());
    assert_near(&decoded(&out), 10, 25, RED, 12);

    let legacy = run(&jpeg, "w=100&auto=format", Some("image/*"));
    assert_eq!(legacy.content_type(), "image/jpeg");
    assert!(legacy.varies_on_accept());

    let forced = run(&jpeg, "w=100&auto=format&fm=png", Some(chrome));
    assert_eq!(forced.content_type(), "image/png");
    assert!(!forced.varies_on_accept());
}

#[test]
fn avif_and_progressive_jpeg_outputs() {
    let png = encoded(&halves(), ImageFormat::Png);
    let avif = run(&png, "w=32&fm=avif", None);
    assert_eq!(avif.content_type(), "image/avif");
    assert_eq!(avif.bytes.get(4..12), Some(&b"ftypavif"[..]));

    let pjpg = run(&png, "w=64&fm=pjpg", None);
    let has_sof2 = pjpg.bytes.windows(2).any(|w| w == [0xFF, 0xC2]);
    assert!(has_sof2, "progressive JPEG has an SOF2 marker");
    assert_near(&decoded(&pjpg), 5, 5, RED, 12);
}

#[test]
fn direct_encoding_matches_prepared_quality_and_bytes() {
    // Keep fine detail so a change of quantizer is visible in the bytes.
    let pixels = flat_then_noisy().crop_imm(210, 0, 24, 24);
    let png = encoded(&pixels, ImageFormat::Png);
    for query in ["fm=jpg", "fm=pjpg", "fm=webp", "fm=avif&q=37", "fm=avif"] {
        let params = TransformParams::parse(query).unwrap();
        let rendered = try_run(&png, &params, None, ExecOptions::default()).unwrap();
        let Action::Render {
            format, quality, ..
        } = rendered.prepared.action
        else {
            panic!("expected a render for {query}");
        };
        let direct = encode(&pixels, format, params.quality, None).unwrap();
        assert!(
            direct == rendered.bytes,
            "{query}: direct encoder differs from the prepared render at {quality:?}"
        );
    }
}

#[test]
fn quality_changes_size() {
    let png = encoded(&flat_then_noisy(), ImageFormat::Png);
    let low = run(&png, "fm=jpg&q=10", None).bytes.len();
    let high = run(&png, "fm=jpg&q=95", None).bytes.len();
    assert!(low < high, "q=10 ({low}) < q=95 ({high})");
}

#[test]
fn color_effects() {
    let png = encoded(&halves(), ImageFormat::Png);
    let gray = decoded(&run(&png, "sat=-100", None));
    let [r, g, b, _] = gray.get_pixel(10, 10).0;
    assert!(r == g && g == b, "grayscale pixel {:?}", [r, g, b]);
    let inverted = decoded(&run(&png, "invert=true", None));
    assert_near(&inverted, 10, 10, RED.map(|c| 255 - c), 0);
    let blurred = decoded(&run(&png, "blur=200", None));
    let [r, _, b, _] = blurred.get_pixel(100, 50).0;
    assert!(r > 60 && b > 60, "edge mixes red and blue: {r} {b}");
    let sharpened = run(&png, "sharp=50", None);
    assert_eq!(sharpened.size(), (200, 100));
}

#[test]
fn entropy_crop_finds_the_detail() {
    let png = encoded(&flat_then_noisy(), ImageFormat::Png);
    let pixels = decoded(&run(&png, "w=100&h=100&fit=crop&crop=entropy", None));
    let gray = |x, y| pixels.get_pixel(x, y).0 == [128, 128, 128, 255];
    let flat = (0..100).filter(|&x| gray(x, 50)).count();
    assert!(flat < 10, "{flat} flat columns in the entropy crop");
}

#[test]
fn exif_orientation_is_applied() {
    let jpeg = jpeg_with_orientation_6();
    let out = run(&jpeg, "fm=png", None);
    assert_eq!(out.size(), (20, 40));
    let pixels = decoded(&out);
    assert_near(&pixels, 10, 5, RED, 20);
    assert_near(&pixels, 10, 35, BLUE, 20);
}

#[test]
fn gif_and_json_outputs() {
    let gif = encoded(&halves(), ImageFormat::Gif);
    let out = run(&gif, "w=50", None);
    assert_eq!(out.content_type(), "image/gif");
    let json = run(&gif, "fm=json&w=50", None);
    assert_eq!(json.content_type(), "application/json");
    let value: serde_json::Value = serde_json::from_slice(&json.bytes).unwrap();
    assert_eq!(value["PixelWidth"], 200);
    assert_eq!(value["PixelHeight"], 100);
    assert_eq!(value["Content-Type"], "image/gif");
}

#[test]
fn rejects_bombs_garbage_and_outside_rects() {
    let resize = TransformParams::parse("w=50").unwrap();
    let png = encoded(&halves(), ImageFormat::Png);
    let small = ExecOptions {
        max_input_pixels: 1000,
        ..ExecOptions::default()
    };
    let default = ExecOptions::default();
    assert!(matches!(
        try_run(&png, &resize, None, small),
        Err(ExecError::TooLarge { .. })
    ));
    assert!(
        try_run(&png, &TransformParams::default(), None, small).is_ok_and(|o| o.passthrough()),
        "serving the original never decodes, so the pixel limit does not apply"
    );
    assert!(matches!(
        try_run(b"not an image", &resize, None, default),
        Err(ExecError::UnsupportedFormat)
    ));
    let truncated = &png[..png.len() / 2];
    let decode = try_run(truncated, &resize, None, default).unwrap_err();
    assert!(matches!(decode, ExecError::Decode(_)));
    assert!(
        std::error::Error::source(&decode).is_some(),
        "the codec error stays on the chain"
    );
    let outside = TransformParams::parse("rect=500,500,10,10").unwrap();
    assert!(matches!(
        try_run(&png, &outside, None, default),
        Err(ExecError::Plan(_))
    ));
}
