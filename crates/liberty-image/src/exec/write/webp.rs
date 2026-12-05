//! Lossy WebP output (`webp`, libwebp).
//!
//! The encoded bytes are copied once out of libwebp's buffer: `WebPMemory`
//! is not `Send` and `unsafe` is forbidden, so it cannot back a `Bytes`.
//! The copy is of compressed output only (tens of KB).

use image::DynamicImage;

use crate::encode::OutputFormat;
use crate::exec::ExecError;

const FORMAT: OutputFormat = OutputFormat::Webp;

/// libwebp's failure code; the code type has no `Display`, its name is the description.
#[derive(Debug, thiserror::Error)]
#[error("libwebp error {0:?}")]
struct LibwebpError(webp::WebPEncodingError);

pub(super) fn encode(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, ExecError> {
    let (width, height) = (image.width(), image.height());
    let encoder = match image {
        DynamicImage::ImageRgb8(buffer) => webp::Encoder::from_rgb(buffer.as_raw(), width, height),
        DynamicImage::ImageRgba8(buffer) => {
            webp::Encoder::from_rgba(buffer.as_raw(), width, height)
        }
        _ => return Err(ExecError::encode(FORMAT, "expected 8-bit RGB or RGBA")),
    };
    let mut config =
        webp::WebPConfig::new().map_err(|()| ExecError::encode(FORMAT, "libwebp mismatch"))?;
    config.quality = f32::from(quality);
    let memory = encoder
        .encode_advanced(&config)
        .map_err(|code| ExecError::encode(FORMAT, LibwebpError(code)))?;
    Ok(memory.to_vec())
}
