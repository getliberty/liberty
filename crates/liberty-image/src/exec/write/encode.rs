//! [`encode`]: rendered pixels to the chosen output format.

use image::DynamicImage;

use super::{avif, jpeg, lossless, webp};
use crate::encode::OutputFormat;
use crate::exec::ExecError;

/// Encodes a rendered image. An omitted quality uses the format's default
/// from [`crate::encode::quality`]. An explicit encoder quality passes
/// through unchanged. JPEG and PNG embed `icc` and other formats ignore it.
///
/// [`OutputFormat::Json`] is not a pixel format and is rejected here.
///
/// O(pixels) time for every format (block transforms and entropy coding are
/// linear); AVIF has the largest constant.
pub fn encode(
    image: &DynamicImage,
    format: OutputFormat,
    quality: Option<u8>,
    icc: Option<&[u8]>,
) -> Result<Vec<u8>, ExecError> {
    let lossy_quality = || {
        quality
            .or_else(|| crate::encode::quality(format, None))
            .ok_or_else(|| ExecError::encode(format, "missing default quality"))
    };
    match format {
        OutputFormat::Jpeg { progressive } => {
            jpeg::encode(image, lossy_quality()?, progressive, icc)
        }
        OutputFormat::Png => lossless::png(image, icc),
        OutputFormat::Gif => lossless::gif(image),
        OutputFormat::Webp => webp::encode(image, lossy_quality()?),
        OutputFormat::Avif => avif::encode(image, lossy_quality()?, avif::DEFAULT_SPEED),
        OutputFormat::Json => Err(ExecError::encode(format, "not a pixel format")),
    }
}
