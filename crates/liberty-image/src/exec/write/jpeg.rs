//! JPEG output (`jpeg-encoder`), O(pixels): optimized Huffman tables, optional
//! progressive scans and an embedded ICC profile for `cs=origin`.

use image::DynamicImage;

use crate::encode::OutputFormat;
use crate::exec::ExecError;

pub(super) fn encode(
    image: &DynamicImage,
    quality: u8,
    progressive: bool,
    icc: Option<&[u8]>,
) -> Result<Vec<u8>, ExecError> {
    let format = OutputFormat::Jpeg { progressive };
    let width = u16::try_from(image.width()).map_err(|e| ExecError::encode(format, e))?;
    let height = u16::try_from(image.height()).map_err(|e| ExecError::encode(format, e))?;
    let rgb;
    let pixels = match image {
        DynamicImage::ImageRgb8(buffer) => buffer.as_raw(),
        other => {
            rgb = other.to_rgb8();
            rgb.as_raw()
        }
    };
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, quality);
    encoder.set_progressive(progressive);
    // Per-image Huffman tables: up to 45 % smaller on flat images. Valid JPEG;
    // zune-jpeg 0.5.15 wrongly decodes some of them,
    // which is why every Liberty JPEG decode uses `jpeg-decoder`.
    encoder.set_optimized_huffman_tables(true);
    if let Some(icc) = icc {
        encoder
            .add_icc_profile(icc)
            .map_err(|e| ExecError::encode(format, e))?;
    }
    encoder
        .encode(pixels, width, height, jpeg_encoder::ColorType::Rgb)
        .map_err(|e| ExecError::encode(format, e))?;
    Ok(out)
}
