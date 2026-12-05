//! Builders for EXIF test files: fields, TIFF blocks, JPEGs carrying them.

use std::io::Cursor;

use exif::experimental::Writer;
use exif::{Field, In, Rational, Tag, Value};
use image::{Rgb, RgbImage};
use liberty_image::metadata::{MetaField, MetadataWants};

pub(super) fn field(tag: Tag, value: Value) -> Field {
    Field {
        tag,
        ifd_num: In::PRIMARY,
        value,
    }
}

pub(super) fn ascii(text: &str) -> Value {
    Value::Ascii(vec![text.as_bytes().to_vec()])
}

pub(super) fn rational(num: u32, denom: u32) -> Rational {
    Rational { num, denom }
}

pub(super) fn one(num: u32, denom: u32) -> Value {
    Value::Rational(vec![rational(num, denom)])
}

pub(super) fn dms(degrees: u32, minutes: u32, seconds: u32) -> Value {
    Value::Rational(vec![
        rational(degrees, 1),
        rational(minutes, 1),
        rational(seconds, 1),
    ])
}

/// The TIFF block (APP1 payload after `Exif\0\0`) holding `fields`.
pub(super) fn tiff(fields: &[Field]) -> Vec<u8> {
    let mut writer = Writer::new();
    for f in fields {
        writer.push_field(f);
    }
    let mut out = Cursor::new(Vec::new());
    writer.write(&mut out, false).unwrap();
    out.into_inner()
}

/// A 20×10 JPEG whose APP1 segment holds `tiff_block`.
pub(super) fn jpeg_with_tiff(tiff_block: &[u8]) -> Vec<u8> {
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend_from_slice(tiff_block);
    let image = RgbImage::from_pixel(20, 10, Rgb([200, 30, 30]));
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, 90);
    encoder.add_app_segment(1, app1).unwrap();
    encoder
        .encode(image.as_raw(), 20, 10, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    out
}

pub(super) fn jpeg_with_exif(fields: &[Field]) -> Vec<u8> {
    jpeg_with_tiff(&tiff(fields))
}

pub(super) fn gps_fields() -> Vec<Field> {
    vec![
        field(Tag::GPSLatitudeRef, ascii("N")),
        field(Tag::GPSLatitude, dms(52, 22, 30)),
        field(Tag::GPSLongitudeRef, ascii("W")),
        field(Tag::GPSLongitude, dms(4, 54, 0)),
        field(Tag::GPSAltitudeRef, Value::Byte(vec![1])),
        field(Tag::GPSAltitude, one(25, 2)),
    ]
}

pub(super) fn camera_fields() -> Vec<Field> {
    let mut fields = vec![
        field(Tag::Make, ascii("Apple")),
        field(Tag::Model, ascii("iPhone 6")),
        field(Tag::Orientation, Value::Short(vec![1])),
        field(Tag::XResolution, one(72, 1)),
        field(Tag::ResolutionUnit, Value::Short(vec![2])),
        field(Tag::Software, ascii("Photos 1.0")),
        field(Tag::DateTime, ascii("2015:02:28 17:13:57")),
        field(Tag::ExposureTime, one(1, 48)),
        field(Tag::FNumber, one(18, 10)),
        field(Tag::PhotographicSensitivity, Value::Short(vec![250])),
        field(Tag::DateTimeOriginal, ascii("2020:03:19 12:25:17")),
        field(Tag::DateTimeDigitized, ascii("2020:03:19 12:25:17")),
        field(Tag::FocalLength, one(17, 4)),
        field(Tag::FocalLengthIn35mmFilm, Value::Short(vec![26])),
        field(Tag::LensMake, ascii("Apple")),
        field(Tag::SubSecTimeOriginal, ascii("900")),
        field(Tag::SubjectArea, Value::Short(vec![2323, 710, 1410, 1412])),
        field(Tag::PixelXDimension, Value::Short(vec![4032])),
        field(Tag::WhiteBalance, Value::Short(vec![0])),
    ];
    fields.extend(gps_fields());
    fields
}

pub(super) fn wants(fields: &[MetaField]) -> MetadataWants {
    fields
        .iter()
        .fold(MetadataWants::NONE, |wants, &f| wants.with(f))
}

pub(super) fn all_exif_wants() -> MetadataWants {
    wants(&[MetaField::Exif, MetaField::Image, MetaField::Location])
}
