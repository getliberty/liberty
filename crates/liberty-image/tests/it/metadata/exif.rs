//! EXIF and location metadata. Names and shapes are the reference's
//! (`exif-reader` 1.2.0, as shown on Sanity's "Image metadata" docs page).

mod build;
mod location;

use exif::{Context, Tag, Value};
use image::{ImageFormat, Rgb, RgbImage};
use liberty_image::metadata::{ExifIssue, ExifTags, ExifValue, MetaField};
use proptest::prelude::*;

use self::build::{
    all_exif_wants, camera_fields, field, jpeg_with_exif, jpeg_with_tiff, tiff, wants,
};
use crate::fixtures::{animated_gif, encoded, probe_and_extract};

fn text(tags: &ExifTags, name: &str) -> String {
    match tags.get(name) {
        Some(ExifValue::Text(t)) => t.clone(),
        other => panic!("{name} is not text: {other:?}"),
    }
}

fn date(tags: &ExifTags, name: &str) -> String {
    match tags.get(name) {
        Some(ExifValue::DateTime(d)) => d.to_string(),
        other => panic!("{name} is not a date: {other:?}"),
    }
}

/// The values of the docs page's `exif` and `image` examples, key by key.
#[test]
fn meta_exif_maps_tags_to_sanity_exif_metadata() {
    let jpeg = jpeg_with_exif(&camera_fields());
    let meta =
        probe_and_extract(&jpeg, wants(&[MetaField::Exif, MetaField::Image]), u64::MAX).unwrap();
    assert_eq!(meta.exif_issue, None);

    let exif = meta.exif.unwrap();
    // Reference names, not the EXIF specification's (`PhotographicSensitivity`).
    assert_eq!(exif.get("ISO"), Some(&ExifValue::Int(250)));
    assert_eq!(
        exif.get("FocalLengthIn35mmFormat"),
        Some(&ExifValue::Int(26))
    );
    assert!(exif.get("PhotographicSensitivity").is_none());
    assert_eq!(
        exif.get("ExposureTime"),
        Some(&ExifValue::Float(0.020_833_333_333_333_332))
    );
    assert_eq!(exif.get("FNumber"), Some(&ExifValue::Float(1.8)));
    assert_eq!(exif.get("FocalLength"), Some(&ExifValue::Float(4.25)));
    assert_eq!(date(&exif, "DateTimeOriginal"), "2020-03-19T12:25:17.000Z");
    assert_eq!(date(&exif, "DateTimeDigitized"), "2020-03-19T12:25:17.000Z");
    assert_eq!(text(&exif, "LensMake"), "Apple");
    assert_eq!(text(&exif, "SubSecTimeOriginal"), "900", "stays text");
    assert_eq!(exif.get("PixelXDimension"), Some(&ExifValue::Int(4032)));
    assert_eq!(exif.get("WhiteBalance"), Some(&ExifValue::Int(0)));
    assert_eq!(
        exif.get("SubjectArea"),
        Some(&ExifValue::List(
            [2323, 710, 1410, 1412].map(ExifValue::Int).to_vec()
        ))
    );
    assert!(exif.get("Make").is_none(), "IFD0 tags are in `image`");

    let image = meta.image.unwrap();
    assert_eq!(text(&image, "Make"), "Apple");
    assert_eq!(text(&image, "Model"), "iPhone 6");
    assert_eq!(image.get("Orientation"), Some(&ExifValue::Int(1)));
    assert_eq!(image.get("XResolution"), Some(&ExifValue::Float(72.0)));
    assert_eq!(image.get("ResolutionUnit"), Some(&ExifValue::Int(2)));
    assert_eq!(text(&image, "Software"), "Photos 1.0");
    assert_eq!(date(&image, "ModifyDate"), "2015-02-28T17:13:57.000Z");
    assert!(
        image.get("DateTime").is_none(),
        "the reference says ModifyDate"
    );
    // Pointers stay, as in the docs example (`ExifOffset`, `GPSInfo`).
    assert!(matches!(image.get("ExifOffset"), Some(ExifValue::Int(n)) if *n > 0));
    assert!(matches!(image.get("GPSInfo"), Some(ExifValue::Int(n)) if *n > 0));
    assert!(
        image.get("ExposureTime").is_none(),
        "EXIF IFD tags are in `exif`"
    );

    for tags in [&exif, &image] {
        assert!(
            tags.iter()
                .all(|(name, _)| !name.starts_with("GPS") || name == "GPSInfo"),
            "no GPS tag in any group: {:?}",
            tags.iter().map(|(n, _)| n).collect::<Vec<_>>()
        );
    }
    assert_eq!(meta.location, None, "location was not asked for");
}

#[test]
fn unknown_tags_are_keyed_by_their_number_like_the_reference() {
    let unknown = Tag(Context::Tiff, 0xFFF0);
    let mut fields = camera_fields();
    fields.push(field(unknown, Value::Short(vec![7])));
    let meta = probe_and_extract(
        &jpeg_with_exif(&fields),
        wants(&[MetaField::Image]),
        u64::MAX,
    )
    .unwrap();
    let image = meta.image.unwrap();
    assert_eq!(image.get("65520"), Some(&ExifValue::Int(7)));
    assert!(
        image.iter().all(|(name, _)| !name.contains("Tag(")),
        "no Debug text as a key: {:?}",
        image.iter().map(|(n, _)| n).collect::<Vec<_>>()
    );
}

#[test]
fn undefined_blobs_are_left_out_and_counted() {
    let mut fields = camera_fields();
    fields.push(field(
        Tag::ExifVersion,
        Value::Undefined(b"0230".to_vec(), 0),
    ));
    let meta = probe_and_extract(
        &jpeg_with_exif(&fields),
        wants(&[MetaField::Exif]),
        u64::MAX,
    )
    .unwrap();
    let exif = meta.exif.unwrap();
    assert!(exif.get("ExifVersion").is_none());
    assert_eq!(exif.omitted(), 1);
}

#[test]
fn files_without_exif_have_no_groups_and_no_issue() {
    let image = RgbImage::from_pixel(8, 8, Rgb([1, 2, 3]));
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 90)
        .encode(image.as_raw(), 8, 8, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    for bytes in [
        jpeg,
        encoded(&image::DynamicImage::ImageRgb8(image), ImageFormat::Png),
    ] {
        let meta = probe_and_extract(&bytes, all_exif_wants(), u64::MAX).unwrap();
        assert_eq!(
            (meta.exif, meta.image, meta.location, meta.exif_issue),
            (None, None, None, None)
        );
    }
}

#[test]
fn formats_that_cannot_carry_exif_are_not_read_and_not_an_issue() {
    let meta = probe_and_extract(&animated_gif(), all_exif_wants(), u64::MAX).unwrap();
    assert_eq!(
        (meta.exif, meta.image, meta.location, meta.exif_issue),
        (None, None, None, None)
    );
}

#[test]
fn a_corrupt_exif_block_is_an_issue_not_an_upload_failure() {
    let mut jpeg = jpeg_with_exif(&camera_fields());
    // Break the TIFF header's magic number (after "Exif\0\0" and the byte order).
    let at = jpeg
        .windows(8)
        .position(|w| w == b"Exif\0\0MM" || w == b"Exif\0\0II")
        .expect("the segment is present")
        + 8;
    jpeg[at] = 0xff;
    let meta = probe_and_extract(&jpeg, wants(&[MetaField::Exif]), u64::MAX).unwrap();
    assert_eq!(meta.exif, None);
    assert!(
        matches!(meta.exif_issue, Some(ExifIssue::Unreadable(_))),
        "{:?}",
        meta.exif_issue
    );
}

proptest! {
    /// Hostile EXIF bytes inside an otherwise valid JPEG never panic, and the
    /// upload still succeeds (a bad block is an issue, not an error).
    #[test]
    fn mutated_exif_blocks_never_panic_and_never_fail_the_upload(
        edits in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..24),
        truncate in prop::option::of(any::<prop::sample::Index>()),
    ) {
        let mut block = tiff(&camera_fields());
        for (at, byte) in edits {
            let i = at.index(block.len());
            block[i] = byte;
        }
        if let Some(cut) = truncate {
            block.truncate(cut.index(block.len()));
        }
        let meta = probe_and_extract(&jpeg_with_tiff(&block), all_exif_wants(), u64::MAX).unwrap();
        // Bounded output: at most one group entry per 12-byte IFD entry.
        for tags in [meta.exif, meta.image].into_iter().flatten() {
            prop_assert!(tags.len() + tags.omitted() <= block.len() / 12 + 1);
        }
    }

    /// Arbitrary bytes, as any format the sniffer might accept, never panic.
    #[test]
    fn arbitrary_bytes_with_exif_wants_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..2048)) {
        // Either outcome is fine; an error must still say what went wrong.
        if let Err(error) = probe_and_extract(&bytes, all_exif_wants(), 1 << 20) {
            prop_assert!(!error.to_string().is_empty());
        }
    }
}
