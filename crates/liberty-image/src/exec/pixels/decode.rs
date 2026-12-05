//! [`decode`]: stored pixels as 8-bit RGB or RGBA, with the pixel limit,
//! the decode peak budget, the EXIF orientation (not applied) and the ICC
//! profile.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, metadata::Orientation};

use super::coding::container_coding;
use super::jpeg::JpegHeader;
use crate::encode::SourceFormat;
use crate::exec::cost::{DecodeShape, PixelLayout, decode_budget};
use crate::exec::options::within_pixels;
use crate::exec::{ExecError, HeaderError, MetadataIssues};

/// A decoded source, still in stored orientation.
#[derive(Debug, Clone)]
pub struct Decoded {
    /// The pixels: 8-bit RGB or RGBA, `1 / shrink` of the stored size
    /// (rounded up) on each axis.
    pub image: DynamicImage,
    /// Stored width and height at full resolution.
    pub full: (u32, u32),
    /// The decode scale divisor: 1, 2, 4 or 8.
    pub shrink: u32,
    /// EXIF orientation to apply for display.
    pub orientation: Orientation,
    /// Embedded ICC profile, if any.
    pub icc: Option<Vec<u8>>,
    /// Orientation or profile metadata that could not be read.
    pub issues: MetadataIssues,
}

impl Decoded {
    /// Whether the pixels carry an alpha channel.
    pub fn has_alpha(&self) -> bool {
        self.image.color().has_alpha()
    }
}

/// Decodes `bytes` of `format`; JPEGs are decoded at `1 / shrink` scale
/// (1, 2, 4 or 8) in the DCT domain, other formats ignore `shrink`.
///
/// Refuses, from the header and before any decoder allocates pixels:
/// sources over `max_pixels` ([`ExecError::TooLarge`]); sources whose
/// estimated peak heap (the decode peak table, `exec/cost`) is over the
/// per-request budget of `max_pixels` 8-bit RGBA pixels even at the largest
/// shrink ([`ExecError::MemoryLimit`]); and anything an `image` codec
/// refuses under the same limits ([`ExecError::DecoderLimit`]). A JPEG over
/// the budget at `shrink` is decoded at the smallest larger shrink that fits
/// ([`Decoded::shrink`] says which).
///
/// O(compressed bytes + output pixels) time, O(output pixels) memory.
pub fn decode(
    bytes: &[u8],
    format: SourceFormat,
    shrink: u32,
    max_pixels: u64,
) -> Result<Decoded, ExecError> {
    let budget = decode_budget(max_pixels);
    if format == SourceFormat::Jpeg {
        let header = JpegHeader::read(bytes)?;
        within_pixels(header.width, header.height, max_pixels)?;
        let shape = DecodeShape {
            format,
            width: header.width,
            height: header.height,
            layout: header.layout,
        };
        let cost = shape.admit(shrink, budget)?;
        return header.decode(cost.shrink, budget);
    }
    let mut decoder = image_decoder(bytes, format, max_pixels)?;
    let (width, height) = decoder.dimensions();
    within_pixels(width, height, max_pixels)?;
    DecodeShape {
        format,
        width,
        height,
        layout: layout_of(&decoder, format, bytes),
    }
    .admit(1, budget)?;
    let (orientation, mut issues) = orientation_of(&mut decoder);
    let icc = match decoder.icc_profile() {
        Ok(icc) => icc,
        Err(error) => {
            issues.icc = Some(HeaderError::from_cause(&error));
            None
        }
    };
    let image = DynamicImage::from_decoder(decoder).map_err(ExecError::image)?;
    Ok(Decoded {
        image: normalize(image),
        full: (width, height),
        shrink: 1,
        orientation,
        icc,
        issues,
    })
}

/// The `image` decoder for `bytes` of the sniffed `format` (never a guessed
/// one, so no other codec sees the bytes), with the decode limits for
/// `max_pixels` set. Parses the header only.
pub(crate) fn image_decoder(
    bytes: &[u8],
    format: SourceFormat,
    max_pixels: u64,
) -> Result<impl ImageDecoder + '_, ExecError> {
    let codec = match format {
        SourceFormat::Png => ImageFormat::Png,
        SourceFormat::Webp => ImageFormat::WebP,
        SourceFormat::Gif => ImageFormat::Gif,
        SourceFormat::Tiff => ImageFormat::Tiff,
        _ => return Err(ExecError::UnsupportedFormat),
    };
    let mut reader = ImageReader::new(Cursor::new(bytes));
    reader.set_format(codec);
    reader.limits(image_limits(max_pixels));
    reader.into_decoder().map_err(ExecError::image)
}

/// The `image` crate limits for a decode of at most `max_pixels` pixels: no
/// side longer than the whole pixel limit, and no single allocation over
/// the decode budget. A codec then refuses oversized headers, tag tables
/// and buffers itself, before allocating them.
fn image_limits(max_pixels: u64) -> image::Limits {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped to u32::MAX first: a side cannot be longer anyway"
    )]
    let side = max_pixels.min(u64::from(u32::MAX)) as u32;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(decode_budget(max_pixels));
    limits
}

/// The sample layout of `bytes` of `format` behind an `image` decoder: the
/// wider of its stored pixel (TIFF CMYK keeps four samples while it
/// decodes) and its output pixel (a palette PNG expands to RGB), and the
/// container's coding. O(container blocks).
pub(crate) fn layout_of(
    decoder: &impl ImageDecoder,
    format: SourceFormat,
    bytes: &[u8],
) -> PixelLayout {
    let output = decoder.color_type();
    let stored = decoder.original_color_type();
    let channels = output.channel_count().max(stored.channel_count());
    let stored_bytes = stored.bits_per_pixel().div_ceil(8);
    let pixel_bytes = u16::from(output.bytes_per_pixel()).max(stored_bytes);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "at most 16 bytes per pixel over at least one channel: at most 128 bits"
    )]
    let bit_depth = (pixel_bytes * 8 / u16::from(channels)) as u8;
    PixelLayout {
        channels,
        bit_depth,
        coding: container_coding(format, bytes),
    }
}

/// The EXIF orientation, upright (with the reason kept) when unreadable.
pub(crate) fn orientation_of(decoder: &mut impl ImageDecoder) -> (Orientation, MetadataIssues) {
    match decoder.orientation() {
        Ok(orientation) => (orientation, MetadataIssues::default()),
        Err(error) => (
            Orientation::NoTransforms,
            MetadataIssues {
                orientation: Some(HeaderError::from_cause(&error)),
                icc: None,
            },
        ),
    }
}

/// Converts any colour type to 8-bit RGB or RGBA (keeping alpha if present).
fn normalize(image: DynamicImage) -> DynamicImage {
    match image {
        DynamicImage::ImageRgb8(_) | DynamicImage::ImageRgba8(_) => image,
        other if other.color().has_alpha() => DynamicImage::ImageRgba8(other.to_rgba8()),
        other => DynamicImage::ImageRgb8(other.to_rgb8()),
    }
}
