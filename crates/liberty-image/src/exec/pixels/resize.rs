//! Cropping and resampling with `fast_image_resize` (SIMD Lanczos3).
//!
//! Each call owns its [`Resizer`]: the premultiplied-alpha and
//! vertical-pass buffers it grows (up to the crop size) are freed when the
//! call returns, so no thread keeps the largest request's buffers between
//! requests, and the render peak (`exec/cost`) bounds them.

use fast_image_resize::images::{CroppedImage, Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{DynamicImage, RgbImage, RgbaImage};

use crate::exec::ExecError;
use crate::params::Rect;
use crate::plan::Size;

/// Crops `crop` out of `image` and resamples it to `size` in one pass.
///
/// `image` must be 8-bit RGB or RGBA. A crop of the whole image at its own
/// size returns `image` itself, without copying.
///
/// O(crop pixels + output pixels) time for the separable two-pass filter
/// (constant taps per output pixel per pass), O(crop width × output
/// height + output pixels) memory (the vertical pass, and a premultiplied
/// copy of the crop with alpha), all freed on return.
pub(crate) fn crop_resize(
    image: DynamicImage,
    crop: Rect,
    size: Size,
) -> Result<DynamicImage, ExecError> {
    let full = Rect::full(image.width(), image.height());
    if crop == full && size == Size::new(crop.width, crop.height) {
        return Ok(image);
    }
    let (pixel_type, buffer) = match &image {
        DynamicImage::ImageRgb8(rgb) => (PixelType::U8x3, rgb.as_raw()),
        DynamicImage::ImageRgba8(rgba) => (PixelType::U8x4, rgba.as_raw()),
        _ => return Err(ExecError::resize("expected 8-bit RGB or RGBA")),
    };
    let source = ImageRef::new(image.width(), image.height(), buffer, pixel_type)
        .map_err(ExecError::resize)?;
    let mut target = Image::new(size.width, size.height, pixel_type);
    let algorithm = if size.width >= crop.width && size.height >= crop.height {
        // Upscaling: Catmull-Rom avoids Lanczos ringing on enlarged edges.
        ResizeAlg::Convolution(FilterType::CatmullRom)
    } else {
        ResizeAlg::Convolution(FilterType::Lanczos3)
    };
    // A cropped view (not `ResizeOptions::crop`) so the filter clamps at the
    // crop edges instead of sampling pixels outside the kept region.
    let view = CroppedImage::new(&source, crop.left, crop.top, crop.width, crop.height)
        .map_err(ExecError::resize)?;
    let options = ResizeOptions::new().resize_alg(algorithm);
    Resizer::new()
        .resize(&view, &mut target, &options)
        .map_err(ExecError::resize)?;
    let pixels = target.into_vec();
    let rebuilt = match pixel_type {
        PixelType::U8x4 => {
            RgbaImage::from_raw(size.width, size.height, pixels).map(DynamicImage::ImageRgba8)
        }
        _ => RgbImage::from_raw(size.width, size.height, pixels).map(DynamicImage::ImageRgb8),
    };
    rebuilt.ok_or_else(|| ExecError::resize("output buffer size mismatch"))
}

#[cfg(test)]
mod tests {
    use image::{Rgb, Rgba};

    use super::*;

    #[test]
    fn crops_then_scales() {
        // Left half red, right half blue; crop the right half and halve it.
        let image = RgbImage::from_fn(100, 50, |x, _| {
            if x < 50 {
                Rgb([255, 0, 0])
            } else {
                Rgb([0, 0, 255])
            }
        });
        let out = crop_resize(
            DynamicImage::ImageRgb8(image),
            Rect {
                left: 50,
                top: 0,
                width: 50,
                height: 50,
            },
            Size::new(25, 25),
        )
        .unwrap();
        assert_eq!((out.width(), out.height()), (25, 25));
        assert_eq!(out.as_rgb8().unwrap().get_pixel(12, 12), &Rgb([0, 0, 255]));
    }

    #[test]
    fn keeps_alpha() {
        let image = RgbaImage::from_pixel(10, 10, Rgba([10, 20, 30, 0]));
        let out = crop_resize(
            DynamicImage::ImageRgba8(image),
            Rect::full(10, 10),
            Size::new(4, 4),
        )
        .unwrap();
        assert_eq!(out.as_rgba8().unwrap().get_pixel(1, 1).0[3], 0);
    }
}
