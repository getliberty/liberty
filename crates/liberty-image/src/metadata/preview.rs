//! Placeholders: `lqip` (a tiny base64 data URL), `blurHash` and `thumbHash`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use image::DynamicImage;

use crate::encode::OutputFormat;
use crate::exec::{ExecError, encode};

/// LQIP width in pixels (Sanity's placeholders are 20 px wide).
const LQIP_WIDTH: u32 = 20;
/// LQIP JPEG quality.
const LQIP_QUALITY: u8 = 40;
/// `BlurHash` components (x, y); 4×3 gives Sanity's 28-character hashes.
const BLURHASH_COMPONENTS: (u32, u32) = (4, 3);
/// Longest side of the image the `BlurHash` is computed from.
const BLURHASH_SAMPLE: u32 = 64;
/// Longest side of the image the `ThumbHash` is computed from.
const THUMBHASH_SAMPLE: u32 = 100;

/// A 20 px wide `data:` URL: JPEG for opaque images, PNG when there is alpha.
pub fn lqip(image: &DynamicImage) -> Result<String, ExecError> {
    let (width, height) = (image.width().max(1), image.height().max(1));
    let max_height = LQIP_WIDTH * 10;
    let scaled =
        (u64::from(LQIP_WIDTH) * u64::from(height) + u64::from(width) / 2) / u64::from(width);
    #[expect(clippy::cast_possible_truncation, reason = "clamped to `max_height`")]
    let small_height = scaled.clamp(1, u64::from(max_height)) as u32;
    let small = image.thumbnail_exact(LQIP_WIDTH, small_height);
    let format = if small.color().has_alpha() {
        OutputFormat::Png
    } else {
        OutputFormat::Jpeg { progressive: false }
    };
    let bytes = encode(&small, format, Some(LQIP_QUALITY), None)?;
    Ok(format!(
        "data:{};base64,{}",
        format.content_type(),
        STANDARD.encode(bytes)
    ))
}

/// The `BlurHash` of `image`, computed on a small thumbnail.
pub fn blur_hash(image: &DynamicImage) -> Result<String, ExecError> {
    let small = image.thumbnail(BLURHASH_SAMPLE, BLURHASH_SAMPLE).to_rgba8();
    let (x, y) = BLURHASH_COMPONENTS;
    blurhash::encode(x, y, small.width(), small.height(), small.as_raw())
        .map_err(|e| ExecError::Placeholder(Box::new(e)))
}

/// The base64 `ThumbHash` of `image` (computed on a ≤ 100 px thumbnail, the
/// algorithm's limit).
pub fn thumb_hash(image: &DynamicImage) -> String {
    let small = image
        .thumbnail(THUMBHASH_SAMPLE, THUMBHASH_SAMPLE)
        .to_rgba8();
    let (width, height) = (small.width() as usize, small.height() as usize);
    STANDARD.encode(thumbhash::rgba_to_thumb_hash(width, height, small.as_raw()))
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage};

    use super::*;

    #[test]
    fn lqip_is_a_small_jpeg_data_url() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(400, 200, Rgb([10, 200, 30])));
        let url = lqip(&image).unwrap();
        let payload = url.strip_prefix("data:image/jpeg;base64,").unwrap();
        let decoded = image::load_from_memory(&STANDARD.decode(payload).unwrap()).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (20, 10));
    }

    #[test]
    fn blur_hash_has_sanity_length() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_fn(50, 30, |x, y| {
            Rgb([
                u8::try_from(x * 5).unwrap(),
                u8::try_from(y * 8).unwrap(),
                90,
            ])
        }));
        assert_eq!(blur_hash(&image).unwrap().len(), 28);
    }
}
