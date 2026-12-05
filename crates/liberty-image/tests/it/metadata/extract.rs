//! Upload-time metadata on programmatic fixtures.

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use liberty_image::exec::{AssetMeta, ExecError};
use liberty_image::metadata::{ImageMetadata, MetaField, MetadataWants, decode_cost};

use crate::fixtures::{
    encoded, halves, jpeg_with_orientation_6, probe_and_extract, transparent_with_square,
};

fn metadata(bytes: &[u8], wants: MetadataWants) -> ImageMetadata {
    probe_and_extract(bytes, wants, u64::MAX).unwrap()
}

#[test]
fn opaque_image_metadata() {
    let meta = metadata(
        &encoded(&halves(), ImageFormat::Png),
        MetadataWants::default(),
    );
    assert_eq!((meta.dimensions.width, meta.dimensions.height), (200, 100));
    assert!((meta.dimensions.aspect_ratio - 2.0).abs() < f64::EPSILON);
    assert!(!meta.has_alpha);
    assert!(meta.is_opaque);
    assert!(meta.lqip.unwrap().starts_with("data:image/jpeg;base64,"));
    assert_eq!(meta.blur_hash.unwrap().len(), 28);
    assert!(
        meta.thumb_hash.is_some(),
        "thumbhash is in the default set (Q8)"
    );
    let palette = meta.palette.unwrap();
    let dominant = palette.dominant.unwrap();
    assert!(dominant.background == "#dc1e1e" || dominant.background == "#1e1edc");
    let half = 100 * 50 / 2;
    assert!(
        dominant.population.abs_diff(half) * 20 <= half,
        "about half of a 100x50 sample: {}",
        dominant.population
    );
}

#[test]
fn alpha_metadata() {
    let meta = metadata(
        &encoded(&transparent_with_square(), ImageFormat::Png),
        MetadataWants::default(),
    );
    assert!(meta.has_alpha);
    assert!(!meta.is_opaque);
    assert!(meta.lqip.unwrap().starts_with("data:image/png;base64,"));
    // Transparent pixels are ignored: the dominant colour is the red square
    // (within resampling error).
    let dominant = meta.palette.unwrap().dominant.unwrap().background;
    let channel = |i: usize| u8::from_str_radix(&dominant[i..i + 2], 16).unwrap();
    assert!(channel(1).abs_diff(0xdc) <= 4, "{dominant}");
    assert!(
        channel(3).abs_diff(0x1e) <= 4 && channel(5).abs_diff(0x1e) <= 4,
        "{dominant}"
    );
}

#[test]
fn default_wants_match_q8() {
    let wants = MetadataWants::default();
    for field in [
        MetaField::Palette,
        MetaField::Lqip,
        MetaField::BlurHash,
        MetaField::ThumbHash,
    ] {
        assert!(wants.contains(field), "{field:?} is in the default set");
    }
    for field in [MetaField::Exif, MetaField::Image, MetaField::Location] {
        assert!(!wants.contains(field), "{field:?} is opt-in");
    }
}

#[test]
fn meta_none_extracts_only_dimensions_alpha_opaque() {
    let meta = metadata(&jpeg_with_orientation_6(), MetadataWants::NONE);
    assert_eq!((meta.dimensions.width, meta.dimensions.height), (20, 40));
    assert!(!meta.has_alpha);
    assert!(meta.is_opaque);
    assert_eq!(
        (meta.lqip, meta.blur_hash, meta.thumb_hash, meta.palette),
        (None, None, None, None)
    );
    assert_eq!(
        (meta.exif, meta.image, meta.location, meta.exif_issue),
        (None, None, None, None)
    );
}

#[test]
fn large_jpeg_uses_full_dimensions_and_produces_a_thumb_hash() {
    // 2000×1000 decodes at 1/8 for metadata; dimensions must still be full size.
    let image = DynamicImage::ImageRgb8(RgbImage::from_fn(2000, 1000, |x, _| {
        Rgb(if x < 1000 {
            [200, 20, 20]
        } else {
            [20, 20, 200]
        })
    }));
    let wants = MetadataWants::default().with(MetaField::ThumbHash);
    let meta = metadata(&encoded(&image, ImageFormat::Jpeg), wants);
    assert_eq!(
        (meta.dimensions.width, meta.dimensions.height),
        (2000, 1000)
    );
    let hash = meta.thumb_hash.unwrap();
    assert!(
        (20..=40).contains(&hash.len()),
        "base64 ThumbHash of ~25 bytes: {hash}"
    );
    let dominant = meta.palette.unwrap().dominant.unwrap().background;
    assert!(
        dominant.starts_with("#c") || dominant.starts_with("#1"),
        "{dominant}"
    );
}

#[test]
fn decode_cost_weighs_the_decode_extract_runs() {
    let large = DynamicImage::ImageRgb8(RgbImage::from_fn(2000, 1000, |_, _| Rgb([9, 9, 9])));
    let jpeg = AssetMeta::probe(&encoded(&large, ImageFormat::Jpeg)).unwrap();
    let thumbnail_scale = decode_cost(&jpeg, u64::MAX).unwrap();
    assert_eq!(thumbnail_scale.shrink, 8);
    let full = jpeg.admit_decode(1, u64::MAX).unwrap();
    assert!(thumbnail_scale.peak_bytes < full.peak_bytes);

    let png = AssetMeta::probe(&encoded(&halves(), ImageFormat::Png)).unwrap();
    assert_eq!(decode_cost(&png, u64::MAX).unwrap().shrink, 1);
    assert!(matches!(
        decode_cost(&png, 100),
        Err(ExecError::TooLarge { limit: 100, .. })
    ));
}
