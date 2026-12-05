//! PNG and GIF output (`image`).

use std::io::Cursor;

use image::codecs::gif::GifEncoder;
use image::codecs::png::PngEncoder;
use image::{DynamicImage, ImageEncoder};

use crate::encode::OutputFormat;
use crate::exec::ExecError;

/// PNG, with the ICC profile embedded when given.
pub(super) fn png(image: &DynamicImage, icc: Option<&[u8]>) -> Result<Vec<u8>, ExecError> {
    const FORMAT: OutputFormat = OutputFormat::Png;
    let mut out = Vec::new();
    let mut encoder = PngEncoder::new(&mut out);
    if let Some(icc) = icc {
        encoder
            .set_icc_profile(icc.to_vec())
            .map_err(|e| ExecError::encode(FORMAT, e))?;
    }
    encoder
        .write_image(
            image.as_bytes(),
            image.width(),
            image.height(),
            image.color().into(),
        )
        .map_err(|e| ExecError::encode(FORMAT, e))?;
    Ok(out)
}

/// A single-frame GIF.
pub(super) fn gif(image: &DynamicImage) -> Result<Vec<u8>, ExecError> {
    const FORMAT: OutputFormat = OutputFormat::Gif;
    let mut out = Cursor::new(Vec::new());
    GifEncoder::new(&mut out)
        .encode(
            image.to_rgba8().as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| ExecError::encode(FORMAT, e))?;
    Ok(out.into_inner())
}
