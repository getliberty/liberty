//! [`AssetMeta`]: what request planning needs to know about a stored asset,
//! read from its headers only. The probe records facts; the limits are
//! applied where a request is decided (`prepare`) and decoded (`decode`).

use image::ImageDecoder;
use image::metadata::Orientation;
use liberty_core::Limits;

use super::animation::frame_count;
use super::sniff::{Sniffed, sniffed};
use crate::encode::SourceFormat;
use crate::exec::cost::{DecodeCost, DecodeShape, PixelLayout, decode_budget};
use crate::exec::options::within_pixels;
use crate::exec::pixels::{JpegHeader, image_decoder, layout_of, orientation_of};
use crate::exec::{ExecError, HeaderError, MetadataIssues};
use crate::metadata::{SvgSizeError, svg_size};

/// Header facts about an asset. Store it at upload time, or [`probe`](Self::probe) it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AssetMeta {
    /// The sniffed format.
    pub format: SourceFormat,
    /// Width after EXIF orientation.
    pub width: u32,
    /// Height after EXIF orientation.
    pub height: u32,
    /// The pixel format has an alpha channel.
    pub has_alpha: bool,
    /// More than one frame (GIF, animated WebP, APNG).
    pub animated: bool,
    /// Frames in the container (1 for a still image), exact while
    /// `width × height × frames` stays within
    /// `Limits::DEFAULT.image.max_input_pixels`; the count stops at the
    /// first frame past it. A lower bound for a container that ends early.
    pub frames: u32,
    /// How the samples are stored: sizes the decode
    /// ([`Action::Render`](crate::exec::Action::Render) `peak_bytes`).
    pub layout: PixelLayout,
    /// Stored size in bytes.
    pub byte_len: u64,
    /// Why the header of a decodable format could not be read, if it could
    /// not. Such an asset is reported as [`SourceFormat::Other`] and served
    /// like an undecodable format.
    pub unreadable_header: Option<HeaderError>,
    /// Orientation or colour profile metadata that could not be read; the
    /// asset is served upright and as sRGB.
    pub issues: MetadataIssues,
}

/// Header facts of a decodable format, in stored orientation.
struct Header {
    width: u32,
    height: u32,
    has_alpha: bool,
    orientation: Orientation,
    layout: PixelLayout,
    issues: MetadataIssues,
}

impl AssetMeta {
    /// Reads `bytes`' headers. Never decodes pixels, and refuses no size:
    /// an image larger than the pixel limit is still stored and served as
    /// it is; only transforms of it are refused (`prepare`).
    ///
    /// AVIF and HEIC are sized from their `meta` box (`heif`); SVG and
    /// other formats Liberty cannot decode are reported as 0 × 0 (an SVG
    /// is sized by [`Self::size_svg`]); all of them with
    /// [`SourceFormat::is_decodable`] false. A header that cannot be read
    /// is kept as [`Self::unreadable_header`] of an [`SourceFormat::Other`]
    /// asset. A header refused under a limit (a tag table larger than the
    /// decode budget, a HEIF `meta` box over its cap) is
    /// [`ExecError::DecoderLimit`].
    ///
    /// O(header bytes + container blocks) time, O(header) memory.
    pub fn probe(bytes: &[u8]) -> Result<Self, ExecError> {
        let byte_len = bytes.len() as u64;
        let undecodable = |format| Self {
            format,
            width: 0,
            height: 0,
            has_alpha: format == SourceFormat::Svg,
            animated: false,
            frames: 1,
            layout: PixelLayout::RGB8,
            byte_len,
            unreadable_header: None,
            issues: MetadataIssues::default(),
        };
        let probed = match sniffed(bytes) {
            Ok(Sniffed::Heif(facts)) => Ok(Self {
                width: facts.width,
                height: facts.height,
                has_alpha: facts.has_alpha,
                ..undecodable(facts.format)
            }),
            Ok(Sniffed::Format(format)) if format.is_decodable() => {
                Self::decodable(format, bytes, byte_len)
            }
            Ok(Sniffed::Format(format)) => return Ok(undecodable(format)),
            Ok(Sniffed::Unknown) => return Err(ExecError::UnsupportedFormat),
            Err(error) => Err(error),
        };
        probed.or_else(|error| {
            let reason = HeaderError::of(&error).ok_or(error)?;
            Ok(Self {
                unreadable_header: Some(reason),
                ..undecodable(SourceFormat::Other)
            })
        })
    }

    /// Sizes an SVG from its root element (`metadata::svg_size`, which
    /// reads at most [`crate::metadata::SVG_SIZE_PREFIX_BYTES`] of `bytes`,
    /// the start of the file): the header probe reports an SVG as 0 × 0.
    /// Other formats are left as they are. O(min(len, 64 KiB)).
    pub fn size_svg(&mut self, bytes: &[u8]) -> Result<(), SvgSizeError> {
        if self.format == SourceFormat::Svg {
            let size = svg_size(bytes)?;
            (self.width, self.height) = (size.width, size.height);
        }
        Ok(())
    }

    /// The header facts of a decodable `format`, oriented upright.
    fn decodable(format: SourceFormat, bytes: &[u8], byte_len: u64) -> Result<Self, ExecError> {
        let max_pixels = Limits::DEFAULT.image.max_input_pixels;
        let Header {
            width,
            height,
            has_alpha,
            orientation,
            layout,
            issues,
        } = header(format, bytes, max_pixels)?;
        let frame_pixels = (u64::from(width) * u64::from(height)).max(1);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to u32::MAX first: no container holds more frames"
        )]
        let cap = (max_pixels / frame_pixels).min(u64::from(u32::MAX)) as u32;
        let frames = frame_count(format, bytes, cap);
        let swaps = matches!(
            orientation,
            Orientation::Rotate90
                | Orientation::Rotate270
                | Orientation::Rotate90FlipH
                | Orientation::Rotate270FlipH
        );
        let (width, height) = if swaps {
            (height, width)
        } else {
            (width, height)
        };
        Ok(Self {
            format,
            width,
            height,
            has_alpha,
            animated: frames > 1,
            frames,
            layout,
            byte_len,
            unreadable_header: None,
            issues,
        })
    }

    /// Pixels over all frames: `width × height × frames`. O(1).
    pub fn all_frame_pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * u64::from(self.frames)
    }

    /// Admits one decode of the first frame for a resize that allows
    /// `1 / shrink`, under the per-request budget of `max_input_pixels`:
    /// the shrink the decoder will use and the decode's estimated peak heap
    /// (the peak table, `exec/cost`). Every caller that decodes weighs
    /// this (transforms through [`Action::Render`](crate::exec::Action::Render),
    /// upload metadata directly). Refuses a source over the pixel limit
    /// ([`ExecError::TooLarge`]) or over the budget at every shrink
    /// ([`ExecError::MemoryLimit`]). O(1).
    pub fn admit_decode(
        &self,
        shrink: u32,
        max_input_pixels: u64,
    ) -> Result<DecodeCost, ExecError> {
        within_pixels(self.width, self.height, max_input_pixels)?;
        DecodeShape {
            format: self.format,
            width: self.width,
            height: self.height,
            layout: self.layout,
        }
        .admit(shrink, decode_budget(max_input_pixels))
    }
}

/// Stored dimensions, alpha, orientation and layout from a header parse,
/// with the `image` decode limits for `max_pixels` set. O(header bytes).
fn header(format: SourceFormat, bytes: &[u8], max_pixels: u64) -> Result<Header, ExecError> {
    if format == SourceFormat::Jpeg {
        let header = JpegHeader::read(bytes)?;
        return Ok(Header {
            width: header.width,
            height: header.height,
            has_alpha: false,
            orientation: header.orientation,
            layout: header.layout,
            issues: header.issues,
        });
    }
    let mut decoder = image_decoder(bytes, format, max_pixels)?;
    let (width, height) = decoder.dimensions();
    let (orientation, mut issues) = orientation_of(&mut decoder);
    if let Err(error) = decoder.icc_profile() {
        issues.icc = Some(HeaderError::from_cause(&error));
    }
    Ok(Header {
        width,
        height,
        has_alpha: decoder.color_type().has_alpha(),
        orientation,
        layout: layout_of(&decoder, format, bytes),
        issues,
    })
}
