//! Programmatic fixture images (no binary blobs in the repository).

use std::io::Cursor;

use bytes::Bytes;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use liberty_image::encode::OutputFormat;
use liberty_image::exec::{Action, AssetMeta, ExecError, ExecOptions, Prepared, transform};
use liberty_image::metadata::{ImageMetadata, MetadataWants, extract};
use liberty_image::params::TransformParams;

pub(crate) const RED: [u8; 3] = [220, 30, 30];
pub(crate) const BLUE: [u8; 3] = [30, 30, 220];

/// 200×100: left half red, right half blue.
pub(crate) fn halves() -> DynamicImage {
    DynamicImage::ImageRgb8(RgbImage::from_fn(200, 100, |x, _| {
        Rgb(if x < 100 { RED } else { BLUE })
    }))
}

/// 64×64 RGBA: transparent except an opaque red centre square.
pub(crate) fn transparent_with_square() -> DynamicImage {
    DynamicImage::ImageRgba8(RgbaImage::from_fn(64, 64, |x, y| {
        if (16..48).contains(&x) && (16..48).contains(&y) {
            Rgba([RED[0], RED[1], RED[2], 255])
        } else {
            Rgba([0, 0, 0, 0])
        }
    }))
}

/// 300×100: flat grey left two thirds, noisy right third.
pub(crate) fn flat_then_noisy() -> DynamicImage {
    DynamicImage::ImageRgb8(RgbImage::from_fn(300, 100, |x, y| {
        if x < 200 {
            Rgb([128, 128, 128])
        } else {
            let v = u8::try_from((x * 37 + y * 91 + x * y) % 256).unwrap();
            Rgb([v, 255 - v, v / 2])
        }
    }))
}

pub(crate) fn encoded(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, format).unwrap();
    out.into_inner()
}

/// A 40×20 JPEG whose EXIF says "rotate 90° clockwise" (orientation 6).
pub(crate) fn jpeg_with_orientation_6() -> Vec<u8> {
    let image = RgbImage::from_fn(40, 20, |x, _| Rgb(if x < 20 { RED } else { BLUE }));
    // Big-endian TIFF header + one IFD entry: Orientation (0x0112), SHORT, 1, value 6.
    let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01".to_vec();
    exif.extend_from_slice(&[0x01, 0x12, 0x00, 0x03, 0, 0, 0, 1, 0x00, 0x06, 0, 0]);
    exif.extend_from_slice(&[0, 0, 0, 0]);
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, 95);
    encoder.add_app_segment(1, exif).unwrap();
    encoder
        .encode(image.as_raw(), 40, 20, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    out
}

/// A 4×4 GIF with three frames: black, then two shades of red.
pub(crate) fn animated_gif() -> Vec<u8> {
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame};
    let mut out = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut out);
        for shade in [0, 120, 240] {
            let image = RgbaImage::from_pixel(4, 4, Rgba([shade, 0, 0, 255]));
            let frame = Frame::from_parts(image, 0, 0, Delay::from_numer_denom_ms(100, 1));
            encoder.encode_frame(frame).unwrap();
        }
    }
    out
}

/// Quadrant colours of [`quadrants`]: top-left, top-right, bottom-left, bottom-right.
pub(crate) const QUADRANTS: [[u8; 3]; 4] =
    [[220, 30, 30], [30, 30, 220], [30, 200, 30], [230, 230, 30]];

/// `width`×`height` in four flat colour quadrants.
pub(crate) fn quadrants(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, y| {
        let index = usize::from(x >= width / 2) + 2 * usize::from(y >= height / 2);
        Rgb(QUADRANTS[index])
    })
}

/// A JPEG of `image` with an embedded ICC profile and optional EXIF orientation.
pub(crate) fn jpeg_with(image: &RgbImage, icc: Option<&[u8]>, orientation: Option<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, 95);
    if let Some(orientation) = orientation {
        let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01".to_vec();
        exif.extend_from_slice(&[0x01, 0x12, 0x00, 0x03, 0, 0, 0, 1, 0x00, orientation, 0, 0]);
        exif.extend_from_slice(&[0, 0, 0, 0]);
        encoder.add_app_segment(1, exif).unwrap();
    }
    if let Some(icc) = icc {
        encoder.add_icc_profile(icc).unwrap();
    }
    let (width, height) = (
        u16::try_from(image.width()).unwrap(),
        u16::try_from(image.height()).unwrap(),
    );
    encoder
        .encode(image.as_raw(), width, height, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    out
}

/// A request decided and executed ([`transform`]).
#[derive(Debug)]
pub(crate) struct Out {
    pub(crate) prepared: Prepared,
    pub(crate) bytes: Bytes,
}

impl Out {
    /// The stored bytes were served unchanged.
    pub(crate) fn passthrough(&self) -> bool {
        self.prepared.action == Action::Passthrough
    }

    /// The `Content-Type` of a rendered or described output.
    pub(crate) fn content_type(&self) -> &'static str {
        match &self.prepared.action {
            Action::Render { format, .. } => format.content_type(),
            Action::Describe(_) => OutputFormat::Json.content_type(),
            Action::Passthrough => panic!("a passthrough is labelled by its source"),
        }
    }

    /// The rendered canvas.
    pub(crate) fn size(&self) -> (u32, u32) {
        match &self.prepared.action {
            Action::Render { plan, .. } => (plan.canvas.width, plan.canvas.height),
            other => panic!("not a render: {other:?}"),
        }
    }

    pub(crate) fn varies_on_accept(&self) -> bool {
        self.prepared.varies_on_accept
    }
}

pub(crate) fn run(source: &[u8], query: &str, accept: Option<&str>) -> Out {
    let params = TransformParams::parse(query).unwrap();
    try_run(source, &params, accept, ExecOptions::default())
        .unwrap_or_else(|e| panic!("{query}: {e}"))
}

pub(crate) fn try_run(
    source: &[u8],
    params: &TransformParams,
    accept: Option<&str>,
    options: ExecOptions,
) -> Result<Out, ExecError> {
    let (prepared, bytes) = transform(&Bytes::copy_from_slice(source), params, accept, &options)?;
    Ok(Out { prepared, bytes })
}

/// Upload metadata as an upload computes it: one probe, then `extract`.
pub(crate) fn probe_and_extract(
    bytes: &[u8],
    wants: MetadataWants,
    max_input_pixels: u64,
) -> Result<ImageMetadata, ExecError> {
    extract(bytes, &AssetMeta::probe(bytes)?, wants, max_input_pixels)
}

pub(crate) fn decoded(output: &Out) -> RgbaImage {
    let image = decode_any(&output.bytes);
    assert_eq!(
        (image.width(), image.height()),
        output.size(),
        "the planned canvas matches the encoded size"
    );
    image.to_rgba8()
}

/// Decodes encoded test output. JPEGs go through `jpeg-decoder`, the decoder
/// the product uses (zune-jpeg 0.5.15 wrongly decodes optimized Huffman tables).
pub(crate) fn decode_any(bytes: &[u8]) -> DynamicImage {
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return image::load_from_memory(bytes).unwrap();
    }
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    let pixels = decoder.decode().unwrap();
    let info = decoder.info().unwrap();
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => {
            DynamicImage::ImageRgb8(RgbImage::from_raw(width, height, pixels).unwrap())
        }
        jpeg_decoder::PixelFormat::L8 => {
            DynamicImage::ImageLuma8(image::GrayImage::from_raw(width, height, pixels).unwrap())
        }
        other => panic!("unexpected test JPEG pixel format {other:?}"),
    }
}

/// Asserts a pixel is within `tolerance` of `expected` on every RGB channel.
pub(crate) fn assert_near(image: &RgbaImage, x: u32, y: u32, expected: [u8; 3], tolerance: u8) {
    let [red, green, blue, _] = image.get_pixel(x, y).0;
    for (got, want) in [red, green, blue].into_iter().zip(expected) {
        assert!(
            got.abs_diff(want) <= tolerance,
            "pixel ({x},{y}) = {:?}, expected {expected:?} ± {tolerance}",
            [red, green, blue]
        );
    }
}
