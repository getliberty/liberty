//! Canvas composition (`fill`, `fillmax`, `pad`) and flattening of
//! transparency, in one pass into one output buffer.

use image::{DynamicImage, RgbImage, RgbaImage};

use crate::params::Rgba;
use crate::plan::TransformPlan;

/// Places `image` (8-bit RGB or RGBA) on the planned canvas.
///
/// Transparent pixels show the canvas colour (`fill` outside the image,
/// `bg` under it); without `alpha_output` the result is flattened onto white.
/// An image that already is the final canvas is returned as is.
pub(super) fn compose(
    image: DynamicImage,
    plan: &TransformPlan,
    alpha_output: bool,
) -> DynamicImage {
    let extends = plan.canvas.width != image.width()
        || plan.canvas.height != image.height()
        || plan.offset.x != 0
        || plan.offset.y != 0;
    let has_alpha = image.color().has_alpha();
    if !extends && (!has_alpha || (alpha_output && plan.background.is_none())) {
        return image;
    }
    let under = plan.background.unwrap_or(Rgba::TRANSPARENT);
    let around = if extends {
        plan.fill.unwrap_or(Rgba::TRANSPARENT)
    } else {
        under
    };
    let finish = |color: Rgba| {
        if alpha_output {
            color
        } else {
            over(color, Rgba::WHITE)
        }
    };
    let around = finish(around);
    let pixel = |x: u32, y: u32| -> Rgba {
        let inside_x = x.checked_sub(plan.offset.x).filter(|&x| x < image.width());
        let inside_y = y.checked_sub(plan.offset.y).filter(|&y| y < image.height());
        let (Some(source_x), Some(source_y)) = (inside_x, inside_y) else {
            return around;
        };
        let source = match &image {
            DynamicImage::ImageRgb8(rgb) => {
                let [r, g, b] = rgb.get_pixel(source_x, source_y).0;
                return Rgba { r, g, b, a: 255 };
            }
            DynamicImage::ImageRgba8(rgba) => {
                let [r, g, b, a] = rgba.get_pixel(source_x, source_y).0;
                Rgba { r, g, b, a }
            }
            _ => Rgba::TRANSPARENT,
        };
        finish(over(source, under))
    };
    let (width, height) = (plan.canvas.width, plan.canvas.height);
    if alpha_output {
        DynamicImage::ImageRgba8(RgbaImage::from_fn(width, height, |x, y| {
            let Rgba { r, g, b, a } = pixel(x, y);
            image::Rgba([r, g, b, a])
        }))
    } else {
        DynamicImage::ImageRgb8(RgbImage::from_fn(width, height, |x, y| {
            let Rgba { r, g, b, .. } = pixel(x, y);
            image::Rgb([r, g, b])
        }))
    }
}

/// Porter-Duff "over" with straight (non-premultiplied) alpha.
fn over(top: Rgba, bottom: Rgba) -> Rgba {
    if top.a == u8::MAX || bottom.a == 0 {
        return top;
    }
    let (top_a, bottom_a) = (u32::from(top.a), u32::from(bottom.a));
    // Alphas scaled to 0–65025 (255²) to stay in integers.
    let below = bottom_a * (255 - top_a);
    let total = top_a * 255 + below;
    if total == 0 {
        return Rgba::TRANSPARENT;
    }
    // Clamped to 255, which a weighted mean of channels never exceeds anyway.
    let mix = |t: u8, b: u8| {
        let value = (u32::from(t) * top_a * 255 + u32::from(b) * below + total / 2) / total;
        value.min(255) as u8
    };
    // Clamped to 255; `total` is at most 255², so it never applies.
    let alpha = ((total + 127) / 255).min(255) as u8;
    Rgba {
        r: mix(top.r, bottom.r),
        g: mix(top.g, bottom.g),
        b: mix(top.b, bottom.b),
        a: alpha,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn over_blends() {
        let half_red = Rgba {
            r: 255,
            g: 0,
            b: 0,
            a: 128,
        };
        let mixed = over(half_red, Rgba::WHITE);
        assert_eq!((mixed.r, mixed.g, mixed.a), (255, 127, 255));
        assert_eq!(over(half_red, Rgba::TRANSPARENT), half_red);
        assert_eq!(over(Rgba::TRANSPARENT, Rgba::WHITE), Rgba::WHITE);
    }
}
