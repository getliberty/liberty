//! [`render`]: runs a plan on decoded pixels.
//!
//! The plan is expressed in displayed (EXIF-oriented, `or`/`flip`ped)
//! coordinates at full resolution. Rendering maps the crop back into the
//! stored, possibly DCT-downscaled pixels, crops and resizes there, and only
//! then rotates, mirrors, colour-converts and composes the small result.

use image::DynamicImage;

use super::Decoded;
use super::canvas::compose;
use super::color::{rgb_profile, to_srgb};
use super::dihedral::Dihedral;
use super::effects;
use super::entropy::entropy_position;
use super::resize::crop_resize;
use crate::exec::ExecError;
use crate::params::Rect;
use crate::plan::{ColorMode, Size, TransformPlan, WindowPosition};

/// Rendered pixels and the ICC profile to embed (only for `cs=origin`).
#[derive(Debug, Clone)]
pub struct Rendered {
    /// Final pixels: 8-bit RGB, or RGBA when `alpha_output` was set.
    pub image: DynamicImage,
    /// Source profile to embed in the output, if the pixels are still in it.
    pub icc: Option<Vec<u8>>,
}

/// Renders `plan` on `decoded`. Set `alpha_output` when the target format
/// keeps transparency; otherwise transparent pixels are flattened onto white.
///
/// O(decoded crop pixels + canvas pixels): one resample, then orientation,
/// colour, effects and composition each touch the output once.
pub fn render(
    decoded: Decoded,
    plan: &TransformPlan,
    alpha_output: bool,
) -> Result<Rendered, ExecError> {
    let exif = Dihedral::from_orientation(decoded.orientation);
    let user = Dihedral::from_params(plan.rotation, plan.flip, plan.flip_first);
    let total = exif.then(user);
    let crop = decoded_crop(&decoded, plan, exif, user)?;

    let resized = crop_resize(decoded.image, crop, total.inverse().size(plan.resize))?;
    let mut image = resized;
    image.apply_orientation(total.to_orientation());
    let icc = convert_color(&mut image, decoded.icc, plan.color)?;
    let image = effects::apply(image, plan.effects);
    Ok(Rendered {
        image: compose(image, plan, alpha_output),
        icc,
    })
}

/// The plan's crop (its source region, narrowed to the crop window if any)
/// in the decoded pixels: stored orientation, `1 / shrink` scale.
fn decoded_crop(
    decoded: &Decoded,
    plan: &TransformPlan,
    exif: Dihedral,
    user: Dihedral,
) -> Result<Rect, ExecError> {
    let displayed_full = exif.size(Size::new(decoded.full.0, decoded.full.1));
    let scaled = Size::new(decoded.image.width(), decoded.image.height());
    let to_scaled = |rect: Rect| scale_rect(rect, decoded.shrink, scaled);
    let region = exif.inverse().rect(plan.source, displayed_full);

    let Some(window) = plan.window else {
        return Ok(to_scaled(region));
    };
    match window.position {
        WindowPosition::At(at) => {
            let in_region = user.inverse().rect(
                Rect {
                    left: at.x,
                    top: at.y,
                    width: window.size.width,
                    height: window.size.height,
                },
                plan.oriented_size(),
            );
            let displayed = Rect {
                left: plan.source.left + in_region.left,
                top: plan.source.top + in_region.top,
                ..in_region
            };
            Ok(to_scaled(exif.inverse().rect(displayed, displayed_full)))
        }
        WindowPosition::Entropy => {
            // Entropy is orientation-free: search in stored pixels.
            let region = to_scaled(region);
            let size = exif.then(user).inverse().size(window.size);
            let size = to_scaled(Rect::full(size.width, size.height));
            let size = Size::new(size.width.min(region.width), size.height.min(region.height));
            let at = entropy_position(&decoded.image, region, size)?;
            Ok(Rect {
                left: region.left + at.x,
                top: region.top + at.y,
                width: size.width,
                height: size.height,
            })
        }
    }
}

/// Converts `image` from its source profile `icc` to sRGB, or keeps the
/// profile for `cs=origin`; returns the profile to embed. Only an RGB
/// profile can be embedded in RGB output; others are dropped and the pixels
/// are taken as sRGB (see `Conversion::Ignored`).
fn convert_color(
    image: &mut DynamicImage,
    icc: Option<Vec<u8>>,
    mode: ColorMode,
) -> Result<Option<Vec<u8>>, ExecError> {
    Ok(match (icc, mode) {
        (Some(icc), ColorMode::Origin) if rgb_profile(&icc).is_some() => Some(icc),
        (Some(icc), _) => {
            to_srgb(image, &icc)?;
            None
        }
        (None, _) => None,
    })
}

/// Maps `rect` of the stored image onto pixels decoded at `1 / shrink` scale
/// (`bounds` in size), by the exact divisor: floor for the start, ceiling for
/// the end, at least one pixel. O(1).
fn scale_rect(rect: Rect, shrink: u32, bounds: Size) -> Rect {
    let shrink = shrink.max(1);
    if shrink == 1 {
        return rect;
    }
    let left = (rect.left / shrink).min(bounds.width.saturating_sub(1));
    let top = (rect.top / shrink).min(bounds.height.saturating_sub(1));
    let right = (rect.left + rect.width).div_ceil(shrink).min(bounds.width);
    let bottom = (rect.top + rect.height).div_ceil(shrink).min(bounds.height);
    Rect {
        left,
        top,
        width: right.saturating_sub(left).max(1),
        height: bottom.saturating_sub(top).max(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_rect_divides_exactly_and_rounds_outwards() {
        let rect = |left, top, width, height| Rect {
            left,
            top,
            width,
            height,
        };
        // 1003×803 decoded at 1/8 is 126×101 (rounded up).
        let bounds = Size::new(126, 101);
        assert_eq!(
            scale_rect(rect(0, 0, 1003, 803), 8, bounds),
            rect(0, 0, 126, 101)
        );
        assert_eq!(
            scale_rect(rect(501, 401, 502, 402), 8, bounds),
            rect(62, 50, 64, 51)
        );
        assert_eq!(
            scale_rect(rect(1000, 800, 3, 3), 8, bounds),
            rect(125, 100, 1, 1)
        );
        assert_eq!(
            scale_rect(rect(3, 5, 10, 10), 1, bounds),
            rect(3, 5, 10, 10)
        );
    }
}
