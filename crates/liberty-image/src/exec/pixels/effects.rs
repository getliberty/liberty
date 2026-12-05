//! Pixel effects: `sat`, `invert`, `blur`, `sharp`.

use image::DynamicImage;

use crate::plan::Effects;

/// Applies `effects` in a fixed order: saturation, invert, blur, sharpen.
pub(super) fn apply(image: DynamicImage, effects: Effects) -> DynamicImage {
    if effects.is_none() {
        return image;
    }
    let mut image = image;
    if let Some(saturation) = effects.saturation {
        map_rgb(&mut image, |rgb| saturate(rgb, saturation));
    }
    if effects.invert {
        map_rgb(&mut image, |[r, g, b]| [255 - r, 255 - g, 255 - b]);
    }
    // The plan has bounded both by `PlanLimits::max_effect_cost`.
    if let Some(blur) = effects.blur {
        image = image.fast_blur(Effects::blur_sigma(blur));
    }
    if let Some(sharpen) = effects.sharpen {
        image = image.unsharpen(Effects::sharpen_sigma(sharpen), 0);
    }
    image
}

/// Blends each channel towards Rec. 601 luma: −100 is grayscale, +100 doubles saturation.
#[expect(
    clippy::cast_possible_truncation,
    reason = "each channel is clamped to 0..=255"
)]
fn saturate(rgb: [u8; 3], saturation: i8) -> [u8; 3] {
    let [red, green, blue] = rgb.map(i32::from);
    let luma = (red * 299 + green * 587 + blue * 114) / 1000;
    let factor = 100 + i32::from(saturation);
    rgb.map(|channel| {
        let value = luma + (i32::from(channel) - luma) * factor / 100;
        value.clamp(0, 255).unsigned_abs() as u8
    })
}

/// Applies `f` to the colour channels of every pixel, leaving alpha untouched.
fn map_rgb(image: &mut DynamicImage, f: impl Fn([u8; 3]) -> [u8; 3]) {
    match image {
        DynamicImage::ImageRgb8(buffer) => {
            for pixel in buffer.pixels_mut() {
                pixel.0 = f(pixel.0);
            }
        }
        DynamicImage::ImageRgba8(buffer) => {
            for pixel in buffer.pixels_mut() {
                let [red, green, blue, alpha] = pixel.0;
                let [red, green, blue] = f([red, green, blue]);
                pixel.0 = [red, green, blue, alpha];
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_desaturation_is_gray() {
        let [r, g, b] = saturate([200, 50, 10], -100);
        assert_eq!((r, g), (g, b));
    }

    #[test]
    fn zero_saturation_change_is_identity() {
        assert_eq!(saturate([200, 50, 10], 0), [200, 50, 10]);
    }
}
