//! [`JpegHeader`]: one JPEG's header read with `jpeg-decoder`, and its
//! decode at a DCT shrink.

use image::metadata::Orientation;
use image::{DynamicImage, RgbImage};
use jpeg_decoder::{CodingProcess, PixelFormat};

use super::frame::{FrameError, frame_header};
use crate::exec::ExecError;
use crate::exec::HeaderError;
use crate::exec::cost::PixelLayout;
use crate::exec::pixels::{Coding, Decoded, MetadataIssues};

/// Why a JPEG could not be decoded, beyond the decoder's own errors.
#[derive(Debug, thiserror::Error)]
enum JpegError {
    #[error("no frame header")]
    NoFrame,
    #[error("the frame header cannot be read: {0}")]
    Frame(#[from] FrameError),
    #[error(
        "the frame header found ({walked:?}, as width, height, components) is not the one decoded ({decoded:?})"
    )]
    FrameMismatch {
        walked: (u16, u16, u8),
        decoded: (u16, u16, u8),
    },
    #[error("side of {length} px does not fit the decoder's 16-bit scale request")]
    Side {
        length: u32,
        #[source]
        source: std::num::TryFromIntError,
    },
    #[error("decoded buffer does not match the frame size")]
    BufferSize,
    #[error("CMYK conversion produced {level}, above 255")]
    Cmyk {
        level: u16,
        #[source]
        source: std::num::TryFromIntError,
    },
    #[error("EXIF orientation {value} is not one of 1 to 8")]
    Orientation { value: String },
}

/// Header facts of a JPEG: stored size, sample layout and EXIF orientation.
pub(crate) struct JpegHeader<'a> {
    decoder: jpeg_decoder::Decoder<&'a [u8]>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) orientation: Orientation,
    pub(crate) layout: PixelLayout,
    /// EXIF that could not be read; the image is served upright.
    pub(crate) issues: MetadataIssues,
    format: PixelFormat,
}

impl<'a> JpegHeader<'a> {
    /// Parses markers up to the frame header. O(header bytes); no pixels.
    pub(crate) fn read(bytes: &'a [u8]) -> Result<Self, ExecError> {
        let failed = |e: jpeg_decoder::Error| ExecError::decode(e);
        let mut decoder = jpeg_decoder::Decoder::new(bytes);
        decoder.read_info().map_err(failed)?;
        let info = decoder
            .info()
            .ok_or_else(|| ExecError::decode(JpegError::NoFrame))?;
        let (orientation, issues) = decoder.exif_data().map_or(
            (Orientation::NoTransforms, MetadataIssues::default()),
            exif_orientation,
        );
        let (channels, bit_depth) = match info.pixel_format {
            PixelFormat::L8 => (1, 8),
            PixelFormat::L16 => (1, 16),
            PixelFormat::RGB24 => (3, 8),
            PixelFormat::CMYK32 => (4, 8),
        };
        // The walked frame header sizes the decode's buffers: it must be
        // the one the decoder read (one frame, one pixel format per
        // component count), or the estimate would describe another image.
        let frame =
            frame_header(bytes).map_err(|error| ExecError::decode(JpegError::Frame(error)))?;
        let walked = (frame.width, frame.height, frame.components);
        let decoded = (info.width, info.height, channels);
        if walked != decoded {
            return Err(ExecError::decode(JpegError::FrameMismatch {
                walked,
                decoded,
            }));
        }
        let coding = match info.coding_process {
            CodingProcess::DctSequential => Coding::JpegSequential(frame.mcu),
            CodingProcess::DctProgressive => Coding::JpegProgressive(frame.mcu),
            CodingProcess::Lossless => Coding::JpegLossless,
        };
        Ok(Self {
            decoder,
            width: u32::from(info.width),
            height: u32::from(info.height),
            orientation,
            layout: PixelLayout {
                channels,
                bit_depth,
                coding,
            },
            issues,
            format: info.pixel_format,
        })
    }

    /// Decodes at `1 / shrink` scale (1, 2, 4 or 8) into 8-bit RGB.
    ///
    /// The caller admits the whole decode first
    /// ([`DecodeShape::admit`](crate::exec::cost::DecodeShape::admit)): that
    /// covers the coefficients a progressive decode allocates at its first
    /// scan. The decoder also refuses an output over `max_bytes` itself.
    pub(crate) fn decode(mut self, shrink: u32, max_bytes: u64) -> Result<Decoded, ExecError> {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to usize::MAX first: no buffer can be larger anyway"
        )]
        let max_bytes = max_bytes.min(usize::MAX as u64) as usize;
        self.decoder.set_max_decoding_buffer_size(max_bytes);
        let failed = |e: jpeg_decoder::Error| ExecError::decode(e);
        let request = |length: u32| {
            u16::try_from(length.div_ceil(shrink.max(1)))
                .map_err(|source| ExecError::decode(JpegError::Side { length, source }))
        };
        let (width, height) = self
            .decoder
            .scale(request(self.width)?, request(self.height)?)
            .map_err(failed)?;
        let pixels = self.decoder.decode().map_err(failed)?;
        let rgb = to_rgb(self.format, pixels)?;
        let (width, height) = (u32::from(width), u32::from(height));
        let image = RgbImage::from_raw(width, height, rgb)
            .ok_or_else(|| ExecError::decode(JpegError::BufferSize))?;
        Ok(Decoded {
            image: DynamicImage::ImageRgb8(image),
            full: (self.width, self.height),
            shrink: shrink.max(1),
            orientation: self.orientation,
            icc: self.decoder.icc_profile(),
            issues: self.issues,
        })
    }
}

/// The orientation in an EXIF block (raw TIFF), upright when it has none.
/// An unreadable block or an orientation outside 1–8 is kept as an issue
/// and read as upright, as browsers do. O(EXIF bytes).
fn exif_orientation(exif: &[u8]) -> (Orientation, MetadataIssues) {
    if let Some(orientation) = Orientation::from_exif_chunk(exif) {
        return (orientation, MetadataIssues::default());
    }
    // `image` reads absent and broken alike as `None`: tell them apart.
    let issue = match exif::Reader::new().read_raw(exif.to_vec()) {
        Err(error) => Some(HeaderError::from_cause(&error)),
        Ok(parsed) => parsed
            .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
            .map(|field| {
                let value = field.display_value().to_string();
                HeaderError::from_cause(&JpegError::Orientation { value })
            }),
    };
    let issues = MetadataIssues {
        orientation: issue,
        icc: None,
    };
    (Orientation::NoTransforms, issues)
}

/// Converts decoder output to 8-bit RGB. O(pixels).
fn to_rgb(format: PixelFormat, pixels: Vec<u8>) -> Result<Vec<u8>, ExecError> {
    Ok(match format {
        PixelFormat::RGB24 => pixels,
        PixelFormat::L8 => pixels.iter().flat_map(|&l| [l, l, l]).collect(),
        PixelFormat::L16 => pixels
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&pair| {
                let level = u16::from_ne_bytes(pair).to_be_bytes()[0];
                [level, level, level]
            })
            .collect(),
        // Naive ink model (as `image` 0.24 did): RGB = (255 − ink) × (255 − K) / 255.
        PixelFormat::CMYK32 => {
            let (cmyk, _) = pixels.as_chunks::<4>();
            let mut rgb = Vec::with_capacity(cmyk.len() * 3);
            for &[c, m, y, k] in cmyk {
                let k = 255 - u16::from(k);
                for ink in [c, m, y] {
                    let level = (255 - u16::from(ink)) * k / 255;
                    rgb.push(
                        u8::try_from(level).map_err(|source| {
                            ExecError::decode(JpegError::Cmyk { level, source })
                        })?,
                    );
                }
            }
            rgb
        }
    })
}
