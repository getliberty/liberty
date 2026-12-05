//! [`plan`]: the entry point that ties target box, fit, anchoring and limits together.

use crate::compat::{CompatPolicy, OrientationOrder};
use crate::params::{ColorSpace, Crop, Decimal, Fit, Rect, TransformParams};

use super::anchor::{Focal, align, place_window};
use super::clamp::{Output, bound_effects, clamp};
use super::fit::{Fitted, fit};
use super::target::resolve_target;
use super::{ColorMode, CropWindow, Effects, PlanError, PlanLimits, Point, Size, TransformPlan};

/// Resolves `params` for a `source` image (EXIF orientation already applied).
pub fn plan(
    params: &TransformParams,
    source: Size,
    limits: PlanLimits,
    compat: &CompatPolicy,
) -> Result<TransformPlan, PlanError> {
    let region = source_region(params, source)?;
    let oriented =
        Size::new(region.width, region.height).transposed_if(params.rotation.swaps_axes());

    let mode = params.fit.unwrap_or(compat.default_fit);
    let crop = params.crop.unwrap_or_default();
    let target = resolve_target(params, mode, oriented);
    let fitted = fit(mode, oriented, target);

    let focal = Focal {
        x: params.focal_x.unwrap_or(Decimal::HALF),
        y: params.focal_y.unwrap_or(Decimal::HALF),
    };
    let window = fitted.window.map(|size| CropWindow {
        size,
        position: place_window(crop, focal, oriented, size),
    });
    let output = clamp(place_output(mode, crop, fitted, target.pad), limits);

    Ok(TransformPlan {
        source: region,
        rotation: params.rotation,
        flip: params.flip,
        flip_first: compat.orientation_order == OrientationOrder::FlipThenRotate,
        window,
        resize: output.resize,
        canvas: output.canvas,
        offset: output.offset,
        fill: params.background.or(compat.fill_background),
        background: params.background,
        effects: bound_effects(effects(params), output.resize, limits, compat.out_of_range)?,
        color: if params.color_space == Some(ColorSpace::Origin) {
            ColorMode::Origin
        } else {
            ColorMode::Srgb
        },
    })
}

/// The part of `source` the plan reads: `rect` cut to the image, or all of it.
fn source_region(params: &TransformParams, source: Size) -> Result<Rect, PlanError> {
    if source.width == 0 || source.height == 0 {
        return Err(PlanError::EmptySource);
    }
    let full = Rect::full(source.width, source.height);
    params
        .rect
        .map_or(Some(full), |rect| {
            rect.intersect(source.width, source.height)
        })
        .ok_or(PlanError::RectOutsideImage {
            width: source.width,
            height: source.height,
        })
}

/// Places the resized image on its canvas: aligned by `crop` for the fill
/// modes (centred otherwise), then grown by `pad` on every side.
fn place_output(mode: Fit, crop: Crop, fitted: Fitted, pad: u32) -> Output {
    let inner = align(
        if matches!(mode, Fit::Fill | Fit::FillMax) {
            crop
        } else {
            Crop::Center
        },
        fitted.canvas.width - fitted.resize.width,
        fitted.canvas.height - fitted.resize.height,
    );
    Output {
        resize: fitted.resize,
        canvas: Size::new(
            fitted.canvas.width.saturating_add(pad.saturating_mul(2)),
            fitted.canvas.height.saturating_add(pad.saturating_mul(2)),
        ),
        offset: Point {
            x: inner.x.saturating_add(pad),
            y: inner.y.saturating_add(pad),
        },
    }
}

fn effects(params: &TransformParams) -> Effects {
    let grayscale = params.color_space == Some(ColorSpace::BlackWhite);
    Effects {
        blur: params.blur,
        sharpen: params.sharpen,
        invert: params.invert,
        saturation: if grayscale {
            Some(-100)
        } else {
            params.saturation.filter(|&sat| sat != 0)
        },
    }
}
