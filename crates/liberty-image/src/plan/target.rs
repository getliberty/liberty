//! The target box: `w`/`h` scaled by `dpr`, bounded by `min-*`/`max-*`
//! (only with `fit=crop`) and shrunk by `pad`.

use crate::params::{Decimal, Fit, TransformParams};

use super::Size;

/// The box the region is fitted into; either side may be unconstrained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Target {
    pub(super) width: Option<u32>,
    pub(super) height: Option<u32>,
    /// Padding on each side, in device pixels.
    pub(super) pad: u32,
}

/// Rounds `length × num / den` to the nearest integer (halves up), at least 1.
/// Saturates at `u32::MAX`, which no image side reaches.
#[expect(clippy::cast_possible_truncation, reason = "clamped to u32::MAX")]
pub(super) fn scaled(length: u32, num: u32, den: u32) -> u32 {
    let den = u64::from(den.max(1));
    let value = (u64::from(length) * u64::from(num) * 2 + den) / (2 * den);
    (value.min(u64::from(u32::MAX)) as u32).max(1)
}

/// Multiplies by the device pixel ratio, rounding to the nearest pixel (≥ 1).
fn device_pixels(css: u32, dpr: Decimal) -> u32 {
    scaled(css, dpr.micros(), Decimal::SCALE)
}

pub(super) fn resolve_target(params: &TransformParams, mode: Fit, region: Size) -> Target {
    let dpr = params.dpr.unwrap_or(Decimal::ONE);
    let device = |css: Option<u32>| css.map(|v| device_pixels(v, dpr));
    let mut width = device(params.width);
    let mut height = device(params.height);

    if mode == Fit::Crop && params.has_size_bounds() {
        // Bound the given sides first; a missing side follows the region's
        // aspect ratio from the bounded other side (width first), then is bounded.
        let bound_w = |w| bound(w, device(params.min_width), device(params.max_width));
        let bound_h = |h| bound(h, device(params.min_height), device(params.max_height));
        let (w, h) = match (width, height) {
            (Some(w), Some(h)) => (bound_w(w), bound_h(h)),
            (None, Some(h)) => {
                let h = bound_h(h);
                (bound_w(scaled(region.width, h, region.height)), h)
            }
            (w, None) => {
                let w = bound_w(w.unwrap_or(region.width));
                (w, bound_h(scaled(region.height, w, region.width)))
            }
        };
        width = Some(w);
        height = Some(h);
    }

    let pad = params
        .pad
        .filter(|&pad| pad > 0)
        .map_or(0, |pad| device_pixels(u32::from(pad), dpr));
    let inner = |side: Option<u32>| side.map(|v| v.saturating_sub(pad.saturating_mul(2)).max(1));
    Target {
        width: inner(width),
        height: inner(height),
        pad,
    }
}

fn bound(value: u32, min: Option<u32>, max: Option<u32>) -> u32 {
    let value = min.map_or(value, |min| value.max(min));
    max.map_or(value, |max| value.min(max))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(query: &str, region: Size) -> Target {
        let params = TransformParams::parse(query).unwrap();
        resolve_target(&params, params.fit.unwrap_or_default(), region)
    }

    #[test]
    fn scaled_rounds_half_up() {
        assert_eq!(scaled(3, 1, 2), 2);
        assert_eq!(scaled(5, 1, 3), 2);
        assert_eq!(scaled(1, 1, 1000), 1);
    }

    #[test]
    fn dpr_multiplies_box_and_pad() {
        let t = target("w=100&h=50&dpr=2&pad=5", Size::new(10, 10));
        assert_eq!((t.width, t.height, t.pad), (Some(180), Some(80), 10));
        let t = target("w=3&dpr=1.5", Size::new(10, 10));
        assert_eq!(t.width, Some(5));
    }

    #[test]
    fn bounds_apply_only_with_fit_crop() {
        let region = Size::new(1000, 500);
        assert_eq!(target("w=50&max-w=40", region).width, Some(50));
        let t = target("w=50&max-w=40&fit=crop", region);
        assert_eq!((t.width, t.height), (Some(40), Some(20)));
        let t = target("fit=crop&min-h=600", region);
        assert_eq!((t.width, t.height), (Some(1000), Some(600)));
    }

    #[test]
    fn pad_never_collapses_box() {
        let t = target("w=10&pad=100", Size::new(10, 10));
        assert_eq!((t.width, t.pad), (Some(1), 100));
    }
}
