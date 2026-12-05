//! GPS location (`meta=location`): the geopoint, its signs and its failures,
//! and the privacy rule that location is never extracted unasked.

use exif::{Field, Tag, Value};
use liberty_image::metadata::{ExifIssue, GpsAxis, GpsError, MetaField, MetadataWants};

use crate::fixtures::probe_and_extract;

use super::build::{ascii, camera_fields, dms, jpeg_with_exif, rational, wants};

#[test]
fn meta_location_reads_gps_as_geopoint() {
    let jpeg = jpeg_with_exif(&camera_fields());
    let meta = probe_and_extract(&jpeg, wants(&[MetaField::Location]), u64::MAX).unwrap();
    let point = meta.location.unwrap();
    // 52°22'30" N, 4°54' W, 12.5 m below sea level.
    assert!((point.lat - 52.375).abs() < 1e-9, "{point:?}");
    assert!((point.lng + 4.9).abs() < 1e-9, "{point:?}");
    assert_eq!(point.alt, Some(-12.5));
    assert_eq!((meta.exif, meta.image), (None, None));
}

#[test]
fn location_without_altitude_has_none() {
    let mut fields = camera_fields();
    fields.retain(|f| !matches!(f.tag, Tag::GPSAltitude | Tag::GPSAltitudeRef));
    let meta = probe_and_extract(
        &jpeg_with_exif(&fields),
        wants(&[MetaField::Location]),
        u64::MAX,
    )
    .unwrap();
    let point = meta.location.expect("the point exists");
    assert_eq!(point.alt, None, "no altitude recorded, none invented");
}

#[test]
fn location_never_extracted_without_meta_location() {
    let jpeg = jpeg_with_exif(&camera_fields());
    for wanted in [
        MetadataWants::NONE,
        MetadataWants::default(),
        wants(&[MetaField::Exif, MetaField::Image]),
    ] {
        let meta = probe_and_extract(&jpeg, wanted, u64::MAX).unwrap();
        assert_eq!(meta.location, None, "{wanted:?}");
        for tags in [meta.exif, meta.image].into_iter().flatten() {
            assert!(
                tags.iter()
                    .all(|(n, _)| !n.starts_with("GPS") || n == "GPSInfo"),
                "{wanted:?}"
            );
        }
    }
}

#[test]
fn southern_and_eastern_hemispheres_have_the_other_sign() {
    let mut fields = camera_fields();
    for f in &mut fields {
        match f.tag {
            Tag::GPSLatitudeRef => f.value = ascii("S"),
            Tag::GPSLongitudeRef => f.value = ascii("E"),
            _ => {}
        }
    }
    let meta = probe_and_extract(
        &jpeg_with_exif(&fields),
        wants(&[MetaField::Location]),
        u64::MAX,
    )
    .unwrap();
    let point = meta.location.unwrap();
    assert!(point.lat < 0.0 && point.lng > 0.0, "{point:?}");
}

fn location_issue(change: impl Fn(&mut Field)) -> Option<ExifIssue> {
    let mut fields = camera_fields();
    fields.iter_mut().for_each(change);
    let meta = probe_and_extract(
        &jpeg_with_exif(&fields),
        wants(&[MetaField::Location]),
        u64::MAX,
    )
    .unwrap();
    assert_eq!(meta.location, None);
    assert_eq!(meta.dimensions.width, 20, "the image itself is fine");
    meta.exif_issue
}

#[test]
fn invalid_gps_is_reported_not_swallowed_and_does_not_fail_the_upload() {
    let out_of_range = location_issue(|f| {
        if f.tag == Tag::GPSLatitude {
            f.value = dms(95, 0, 0);
        }
    });
    assert_eq!(out_of_range, Some(ExifIssue::Gps(GpsError::OutOfRange)));
    let zero_denominator = location_issue(|f| {
        if f.tag == Tag::GPSLongitude {
            f.value = Value::Rational(vec![rational(1, 0), rational(0, 1), rational(0, 1)]);
        }
    });
    assert_eq!(
        zero_denominator,
        Some(ExifIssue::Gps(GpsError::BadCoordinate {
            axis: GpsAxis::Longitude
        }))
    );
    let bad_letter = location_issue(|f| {
        if f.tag == Tag::GPSLatitudeRef {
            f.value = ascii("X");
        }
    });
    assert_eq!(
        bad_letter,
        Some(ExifIssue::Gps(GpsError::BadReference {
            axis: GpsAxis::Latitude
        }))
    );
}
