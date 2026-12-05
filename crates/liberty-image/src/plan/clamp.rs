//! Output limits: scales an oversized plan down proportionally so that no
//! side exceeds `max_dimension` and the canvas stays within `max_pixels`,
//! and bounds the work of `blur` and `sharp` by `max_effect_cost`.

use super::target::scaled;
use super::{Effects, PlanError, PlanLimits, Point, Size};
use crate::compat::OutOfRange;

/// Fixed-point denominator for the pixel-budget factor.
const DEN: u32 = 1 << 20;

/// Output geometry that the limits apply to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Output {
    pub(super) resize: Size,
    pub(super) canvas: Size,
    pub(super) offset: Point,
}

/// Scales `output` to fit `limits`.
pub(super) fn clamp(output: Output, limits: PlanLimits) -> Output {
    let Some((num, den)) = factor(output.canvas, limits) else {
        return output;
    };
    let max = limits.max_dimension.max(1);
    let Output {
        resize,
        canvas,
        offset,
    } = output;
    let shrink = |value: u32| scaled(value, num, den).min(max);
    let canvas = Size::new(shrink(canvas.width), shrink(canvas.height));
    let resize = Size::new(
        shrink(resize.width).min(canvas.width),
        shrink(resize.height).min(canvas.height),
    );
    let place = |value: u32, free: u32| {
        if value == 0 {
            0
        } else {
            scaled(value, num, den).min(free)
        }
    };
    Output {
        resize,
        canvas,
        offset: Point {
            x: place(offset.x, canvas.width - resize.width),
            y: place(offset.y, canvas.height - resize.height),
        },
    }
}

/// The scale factor `num / den` (< 1) needed, or `None` when within limits.
fn factor(canvas: Size, limits: PlanLimits) -> Option<(u32, u32)> {
    let max = limits.max_dimension.max(1);
    let budget = limits.max_pixels.max(1);
    let area = |size: Size| u64::from(size.width) * u64::from(size.height);
    let longest = canvas.width.max(canvas.height);
    let by_side = (longest > max).then_some((max, longest));
    let by_area = (area(canvas) > budget).then(|| {
        // num/DEN ≈ sqrt(budget / area), then stepped down until the rounded result fits.
        let squared = (u128::from(budget) << 40) / u128::from(area(canvas));
        #[expect(clippy::cast_possible_truncation, reason = "clamped to `DEN`, a u32")]
        let mut num = squared.isqrt().min(u128::from(DEN)) as u32;
        let fits = |num: u32| {
            area(Size::new(
                scaled(canvas.width, num, DEN),
                scaled(canvas.height, num, DEN),
            )) <= budget
        };
        while num > 1 && !fits(num) {
            num = num.saturating_sub((num / 4096).max(1));
        }
        (num, DEN)
    });
    match (by_side, by_area) {
        (Some(a), Some(b)) => {
            let a_smaller = u64::from(a.0) * u64::from(b.1) <= u64::from(b.0) * u64::from(a.1);
            Some(if a_smaller { a } else { b })
        }
        (a, b) => a.or(b),
    }
}

/// Bounds the effects' cost ([`Effects::cost`]: only `sharp` grows with
/// its value) by `limits.max_effect_cost`. A costlier `sharp` is weakened to
/// the strongest value that fits (dropped if none does) under
/// [`OutOfRange::Clamp`], or refused with [`PlanError::EffectTooCostly`]
/// under [`OutOfRange::Reject`].
///
/// O(1) within budget; over it, O(value) ≤ 100 constant-time steps (a
/// descending scan, on the rare over-budget path only).
pub(super) fn bound_effects(
    effects: Effects,
    resize: Size,
    limits: PlanLimits,
    policy: OutOfRange,
) -> Result<Effects, PlanError> {
    let limit = limits.max_effect_cost;
    let cost = |sharpen: u8| {
        Effects {
            sharpen: Some(sharpen),
            ..effects
        }
        .cost(resize)
    };
    let Some(sharp) = effects.sharpen.filter(|&sharp| cost(sharp) > limit) else {
        return Ok(effects);
    };
    if policy == OutOfRange::Reject {
        return Err(PlanError::EffectTooCostly {
            cost: cost(sharp),
            limit,
        });
    }
    // The radius grows with the value, so the first fit scanning down is the strongest.
    Ok(Effects {
        sharpen: (1..sharp).rev().find(|&weaker| cost(weaker) <= limit),
        ..effects
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(width: u32, height: u32) -> Output {
        Output {
            resize: Size::new(width, height),
            canvas: Size::new(width, height),
            offset: Point::default(),
        }
    }

    #[test]
    fn keeps_small_outputs() {
        let small = output(100, 50);
        assert_eq!(clamp(small, PlanLimits::default()), small);
    }

    #[test]
    fn scales_large_outputs_proportionally() {
        let limits = PlanLimits {
            max_dimension: 1000,
            ..PlanLimits::default()
        };
        let clamped = clamp(output(20_000, 10_000), limits);
        assert_eq!(clamped.canvas, Size::new(1000, 500));
        assert_eq!(clamped.resize, Size::new(1000, 500));
    }

    #[test]
    fn respects_pixel_budget() {
        let limits = PlanLimits {
            max_dimension: 10_000,
            max_pixels: 1_000_000,
            ..PlanLimits::default()
        };
        let clamped = clamp(output(8000, 6000), limits);
        let area = u64::from(clamped.canvas.width) * u64::from(clamped.canvas.height);
        assert!(area <= 1_000_000 && area > 990_000, "{clamped:?}");
        let (w, h) = (clamped.canvas.width, clamped.canvas.height);
        assert!((w * 3).abs_diff(h * 4) <= 4, "{clamped:?}");
    }
}
