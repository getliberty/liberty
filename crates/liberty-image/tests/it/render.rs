//! Rendering in stored orientation: orientation, crop windows, DCT-scaled
//! decoding and colour management must match a straightforward reference.

use image::metadata::Orientation;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use liberty_image::encode::SourceFormat;
use liberty_image::exec::decode;
use moxcms::ColorProfile;

use crate::fixtures::{
    BLUE, QUADRANTS, RED, assert_near, decoded, encoded, halves, jpeg_with, quadrants, run,
};

/// The quadrant colour expected at each output corner, from a 2×2 reference
/// put through `image`'s own rotate/flip operations.
fn reference_corners(steps: &[Orientation]) -> [[u8; 3]; 4] {
    let mut tiny = DynamicImage::ImageRgb8(quadrants(2, 2));
    for &step in steps {
        tiny.apply_orientation(step);
    }
    let tiny = tiny.to_rgb8();
    let (w, h) = (tiny.width() - 1, tiny.height() - 1);
    [(0, 0), (w, 0), (0, h), (w, h)].map(|(x, y)| tiny.get_pixel(x, y).0)
}

fn corners_match(query: &str, source: &[u8], expected: [[u8; 3]; 4], tolerance: u8) {
    let out = decoded(&run(source, query, None));
    let (w, h) = (out.width() - 3, out.height() - 3);
    for ((x, y), colour) in [(2, 2), (w, 2), (2, h), (w, h)].into_iter().zip(expected) {
        assert_near(&out, x, y, colour, tolerance);
    }
}

#[test]
fn rotation_and_flip_match_reference_in_every_combination() {
    let png = encoded(
        &DynamicImage::ImageRgb8(quadrants(200, 100)),
        ImageFormat::Png,
    );
    let rotations = [
        ("0", None),
        ("90", Some(Orientation::Rotate90)),
        ("180", Some(Orientation::Rotate180)),
        ("270", Some(Orientation::Rotate270)),
    ];
    let flips = [
        ("", None),
        ("h", Some(Orientation::FlipHorizontal)),
        ("v", Some(Orientation::FlipVertical)),
        ("hv", Some(Orientation::Rotate180)),
    ];
    for (or, rotate) in rotations {
        for (flip, mirror) in flips {
            let steps: Vec<Orientation> = rotate.into_iter().chain(mirror).collect();
            let query = format!("or={or}&flip={flip}&w=60&fm=png");
            corners_match(&query, &png, reference_corners(&steps), 2);
        }
    }
}

#[test]
fn exif_orientation_composes_with_or_and_flip() {
    let stored = quadrants(160, 80);
    for exif in 1..=8 {
        let jpeg = jpeg_with(&stored, None, Some(exif));
        let orientation = Orientation::from_exif(exif).unwrap();
        let steps = [
            orientation,
            Orientation::Rotate90,
            Orientation::FlipHorizontal,
        ];
        corners_match(
            "or=90&flip=h&w=40&fm=png",
            &jpeg,
            reference_corners(&steps),
            30,
        );
        corners_match("fm=png", &jpeg, reference_corners(&[orientation]), 30);
    }
}

#[test]
fn crop_windows_are_taken_after_rotation() {
    let png = encoded(&halves(), ImageFormat::Png);
    // or=90 puts the red left half on top of a 100×200 image.
    let cases = [
        ("crop=top", RED),
        ("crop=bottom", BLUE),
        ("crop=top&flip=v", BLUE),
        ("crop=focalpoint&fp-y=0.9", BLUE),
    ];
    for (crop, colour) in cases {
        let query = format!("or=90&w=50&h=50&fit=crop&{crop}");
        let out = decoded(&run(&png, &query, None));
        for (x, y) in [(2, 2), (47, 47), (25, 25)] {
            assert_near(&out, x, y, colour, 2);
        }
    }
}

#[test]
fn dct_scaled_jpeg_decoding_keeps_geometry() {
    // 1600×800 quadrants resized to 200 px wide: decoded at 1/8 internally.
    let jpeg = jpeg_with(&quadrants(1600, 800), None, None);
    let out = run(&jpeg, "w=200&fm=png", None);
    assert_eq!(out.size(), (200, 100));
    corners_match("w=200&fm=png", &jpeg, QUADRANTS, 12);
    let pixels = decoded(&out);
    // The quadrant boundary stays at the middle (within a pixel of blending).
    assert_near(&pixels, 97, 50, QUADRANTS[2], 25);
    assert_near(&pixels, 102, 50, QUADRANTS[3], 25);
    // A crop of the bottom-right quadrant, also scaled.
    corners_match(
        "rect=800,400,800,400&w=100&fm=png",
        &jpeg,
        [QUADRANTS[3]; 4],
        12,
    );
}

/// Work-counting test for the decode hot path: at `1 / shrink` the decoder
/// produces ⌈w/s⌉ × ⌈h/s⌉ pixels, so work after entropy decoding falls with s².
/// Sizes not divisible by 8 check the rounding, and crops stay on content.
#[test]
fn dct_decode_work_scales_with_shrink_squared() {
    let jpeg = jpeg_with(&quadrants(1003, 803), None, None);
    for shrink in [1, 2, 4, 8] {
        let decoded = decode(&jpeg, SourceFormat::Jpeg, shrink, u64::MAX).unwrap();
        let expected = (1003_u32.div_ceil(shrink), 803_u32.div_ceil(shrink));
        assert_eq!((decoded.image.width(), decoded.image.height()), expected);
        assert_eq!((decoded.full, decoded.shrink), ((1003, 803), shrink));
    }
    // The bottom-right quadrant starts at (502, 402): an odd offset at 1/8.
    corners_match(
        "rect=502,402,501,401&w=60&fm=png",
        &jpeg,
        [QUADRANTS[3]; 4],
        12,
    );
}

fn p3_jpeg() -> (Vec<u8>, Vec<u8>) {
    let p3 = ColorProfile::new_display_p3().encode().unwrap();
    let image = RgbImage::from_pixel(64, 64, Rgb([200, 30, 30]));
    (jpeg_with(&image, Some(&p3), None), p3)
}

#[test]
fn display_p3_sources_are_converted_to_srgb() {
    let (jpeg, _) = p3_jpeg();
    let out = decoded(&run(&jpeg, "w=32&fm=png", None));
    let [r, g, _, _] = out.get_pixel(16, 16).0;
    assert!(
        r > 205 && g < 25,
        "P3 red is more saturated in sRGB: {r} {g}"
    );
}

#[test]
fn cs_origin_keeps_pixels_and_embeds_the_profile() {
    let (jpeg, p3) = p3_jpeg();
    for (query, format) in [
        ("w=32&cs=origin", ImageFormat::Jpeg),
        ("w=32&cs=origin&fm=png", ImageFormat::Png),
    ] {
        let out = run(&jpeg, query, None);
        let mut decoder =
            image::ImageReader::with_format(std::io::Cursor::new(&out.bytes[..]), format)
                .into_decoder()
                .unwrap();
        let embedded = image::ImageDecoder::icc_profile(&mut decoder).unwrap();
        assert_eq!(embedded.as_deref(), Some(&p3[..]), "{query}");
        assert_near(&decoded(&out), 16, 16, [200, 30, 30], 8);
    }
}

#[test]
fn cs_origin_converts_to_srgb_when_the_output_cannot_carry_the_profile() {
    let (jpeg, _) = p3_jpeg();
    let chrome = Some("image/webp,image/*");
    for (query, accept) in [
        ("w=32&cs=origin&fm=webp", None),
        ("w=32&cs=origin&auto=format", chrome),
    ] {
        let out = run(&jpeg, query, accept);
        assert_ne!(out.content_type(), "image/jpeg", "{query}");
        let [r, g, _, _] = decoded(&out).get_pixel(16, 16).0;
        assert!(r > 205 && g < 25, "{query}: P3 red converted: {r} {g}");
    }
}

#[test]
fn cs_origin_never_embeds_a_non_rgb_profile() {
    let gray = ColorProfile::new_gray_with_gamma(2.2).encode().unwrap();
    let image = RgbImage::from_pixel(64, 64, Rgb([90, 90, 90]));
    let jpeg = jpeg_with(&image, Some(&gray), None);
    let out = run(&jpeg, "w=32&cs=origin&fm=png", None);
    let mut decoder =
        image::ImageReader::with_format(std::io::Cursor::new(&out.bytes[..]), ImageFormat::Png)
            .into_decoder()
            .unwrap();
    assert_eq!(
        image::ImageDecoder::icc_profile(&mut decoder).unwrap(),
        None
    );
    assert_near(&decoded(&out), 16, 16, [90, 90, 90], 4);
}

/// A flat-colour JPEG with optimized Huffman tables (as `jpeg-encoder` and many
/// tools write them) must decode to its colour at every shrink factor.
#[test]
fn optimized_huffman_flat_jpeg_decodes_to_its_colour() {
    // 64×64 flat red: zune-jpeg 0.5.15 decodes this file with errors up to 81.
    const COLOUR: [u8; 3] = [200, 30, 30];
    let image = RgbImage::from_pixel(64, 64, Rgb(COLOUR));
    let mut source = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut source, 90);
    encoder.set_optimized_huffman_tables(true);
    encoder
        .encode(image.as_raw(), 64, 64, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    for query in ["fm=png", "fm=png&w=32", "fm=png&w=8", "fm=jpg&w=50"] {
        let output = decoded(&run(&source, query, None));
        let worst = output
            .pixels()
            .flat_map(|pixel| (0..3).map(move |c| pixel.0[c].abs_diff(COLOUR[c])))
            .max()
            .unwrap();
        assert!(worst <= 4, "{query}: max channel error {worst}");
    }
}
