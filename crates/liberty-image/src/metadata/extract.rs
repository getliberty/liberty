//! [`extract`]: upload-time metadata of an image file.
//!
//! The image is decoded once (JPEGs at up to 1/8 scale in the DCT domain),
//! scaled once to a ≤ 128 px sRGB thumbnail, and every placeholder and the
//! palette are computed from that thumbnail.

use image::DynamicImage;

use super::exif::{ExifIssue, ExifTags, fields};
use super::location::GeoPoint;
use super::wants::{MetaField, MetadataWants};
use super::{Palette, blur_hash, lqip, palette, thumb_hash};
use crate::encode::OutputFormat;
use crate::exec::{AssetMeta, DecodeCost, ExecError, RenderShape, crop_resize, decode, to_srgb};
use crate::params::Rect;
use crate::plan::{Effects, Size};

/// Longest side of the shared thumbnail.
const THUMBNAIL: u32 = 128;

/// `sanity.imageDimensions`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dimensions {
    /// Width in pixels (after EXIF orientation).
    pub width: u32,
    /// Height in pixels (after EXIF orientation).
    pub height: u32,
    /// `width / height`.
    pub aspect_ratio: f64,
}

impl Dimensions {
    /// `width × height`, with their aspect ratio (a zero height counts as 1).
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            aspect_ratio: f64::from(width) / f64::from(height.max(1)),
        }
    }
}

/// `sanity.imageMetadata`.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageMetadata {
    /// Pixel dimensions.
    pub dimensions: Dimensions,
    /// The image has an alpha channel.
    pub has_alpha: bool,
    /// Every pixel is fully opaque.
    pub is_opaque: bool,
    /// Placeholder data URL.
    pub lqip: Option<String>,
    /// `BlurHash` string.
    pub blur_hash: Option<String>,
    /// `ThumbHash`, base64.
    pub thumb_hash: Option<String>,
    /// Colour palette.
    pub palette: Option<Palette>,
    /// The EXIF IFD tags (`meta=exif`).
    pub exif: Option<ExifTags>,
    /// The IFD0 tags (`meta=image`).
    pub image: Option<ExifTags>,
    /// The GPS position (`meta=location`).
    pub location: Option<GeoPoint>,
    /// Why a requested EXIF-derived field is absent although the file has an
    /// EXIF block; never fails the upload.
    pub exif_issue: Option<ExifIssue>,
}

/// Extracts metadata from an uploaded file whose header facts are `meta`
/// (the caller's [`AssetMeta::probe`] of `bytes`, so the headers are read
/// once per upload).
///
/// O(compressed bytes + w × h / s²) for the decode at shrink `s` (JPEG; `s` = 1
/// for other formats), then O(1): every placeholder works on the ≤ 128 px
/// thumbnail, so their cost does not grow with the upload.
pub fn extract(
    bytes: &[u8],
    meta: &AssetMeta,
    wants: MetadataWants,
    max_input_pixels: u64,
) -> Result<ImageMetadata, ExecError> {
    let (width, height) = (meta.width, meta.height);
    let decoded = decode(bytes, meta.format, thumbnail_shrink(meta), max_input_pixels)?;
    let is_opaque = decoded
        .image
        .as_rgba8()
        .is_none_or(|rgba| rgba.pixels().all(|p| p.0[3] == u8::MAX));
    let exif = fields(bytes, meta.format, wants);
    let orientation = decoded.orientation;
    let icc = decoded.icc;
    let stored = Size::new(decoded.image.width(), decoded.image.height());
    let mut thumbnail = crop_resize(
        decoded.image,
        Rect::full(stored.width, stored.height),
        fit_within(stored, THUMBNAIL),
    )?;
    thumbnail.apply_orientation(orientation);
    if let Some(icc) = icc {
        to_srgb(&mut thumbnail, &icc)?;
    }
    let thumbnail: &DynamicImage = &thumbnail;
    Ok(ImageMetadata {
        dimensions: Dimensions::new(width, height),
        has_alpha: meta.has_alpha,
        is_opaque,
        lqip: wants
            .contains(MetaField::Lqip)
            .then(|| lqip(thumbnail))
            .transpose()?,
        blur_hash: wants
            .contains(MetaField::BlurHash)
            .then(|| blur_hash(thumbnail))
            .transpose()?,
        thumb_hash: wants
            .contains(MetaField::ThumbHash)
            .then(|| thumb_hash(thumbnail)),
        palette: wants
            .contains(MetaField::Palette)
            .then(|| palette(thumbnail)),
        exif: exif.exif,
        image: exif.image,
        location: exif.location,
        exif_issue: exif.issue,
    })
}

/// Admits the one decode [`extract`] runs for `meta`, under the per-request
/// budget of `max_input_pixels`: its shrink, and the estimated peak heap of
/// the whole extraction (the decode, or the resize to the thumbnail, which
/// holds a premultiplied copy of an image with alpha), which a caller holds
/// from the process-wide decode memory while `extract` runs.
/// Refuses what `extract` would refuse for size ([`ExecError::TooLarge`],
/// [`ExecError::MemoryLimit`]). O(1).
pub fn decode_cost(meta: &AssetMeta, max_input_pixels: u64) -> Result<DecodeCost, ExecError> {
    let decode = meta.admit_decode(thumbnail_shrink(meta), max_input_pixels)?;
    let source = Size::new(meta.width, meta.height);
    let stored = |side: u32| side.div_ceil(decode.shrink.max(1));
    let thumbnail = fit_within(
        Size::new(stored(source.width), stored(source.height)),
        THUMBNAIL,
    );
    let render = RenderShape {
        decode,
        source,
        alpha: meta.has_alpha,
        content: source,
        resize: thumbnail,
        effects: Effects::default(),
        canvas: thumbnail,
        format: OutputFormat::Json,
    };
    Ok(DecodeCost {
        peak_bytes: render.peak_bytes(),
        ..decode
    })
}

/// The largest decode shrink that still leaves the longest side at least
/// [`THUMBNAIL`] pixels (JPEGs decode at it in the DCT domain).
fn thumbnail_shrink(meta: &AssetMeta) -> u32 {
    let longest = meta.width.max(meta.height);
    [8, 4, 2]
        .into_iter()
        .find(|&s| longest / s >= THUMBNAIL)
        .unwrap_or(1)
}

/// `size` scaled down (never up) so that its longest side is at most `max`.
fn fit_within(size: Size, max: u32) -> Size {
    let longest = size.width.max(size.height);
    if longest <= max {
        return size;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped to `max`: `side <= longest`, so the scaled side is at most `max`"
    )]
    let scale = |side: u32| {
        let scaled =
            (u64::from(side) * u64::from(max) + u64::from(longest) / 2) / u64::from(longest);
        (scaled.min(u64::from(max)) as u32).max(1)
    };
    Size::new(scale(size.width), scale(size.height))
}
