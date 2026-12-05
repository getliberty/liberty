//! Pins of the cache key layout, and the fixtures the sensitivity tests share.

use bytes::Bytes;
use liberty_core::{Sha1Hex, Sha256Hex};
use sha2::Digest;

use super::key::cache_key;
use crate::compat::CompatPolicy;
use crate::encode::OutputFormat;
use crate::exec::{Action, ExecOptions};
use crate::params::{Flip, Rect, Rgba, Rotation};
use crate::plan::{
    ColorMode, CropWindow, Effects, PlanLimits, Point, Size, TransformPlan, WindowPosition,
};

pub(super) fn plan() -> TransformPlan {
    TransformPlan {
        source: Rect {
            left: 1,
            top: 2,
            width: 300,
            height: 200,
        },
        rotation: Rotation::Cw90,
        flip: Flip {
            horizontal: true,
            vertical: false,
        },
        flip_first: false,
        window: Some(CropWindow {
            size: Size::new(100, 80),
            position: WindowPosition::At(Point { x: 3, y: 4 }),
        }),
        resize: Size::new(50, 40),
        canvas: Size::new(60, 50),
        offset: Point { x: 5, y: 6 },
        fill: Some(Rgba {
            r: 1,
            g: 2,
            b: 3,
            a: 4,
        }),
        background: Some(Rgba {
            r: 5,
            g: 6,
            b: 7,
            a: 8,
        }),
        effects: Effects {
            blur: Some(9),
            sharpen: Some(10),
            invert: true,
            saturation: Some(-11),
        },
        color: ColorMode::Origin,
    }
}

pub(super) fn render(plan: &TransformPlan) -> Action {
    render_as(
        *plan,
        OutputFormat::Jpeg { progressive: true },
        Some(80),
        2,
        false,
    )
}

pub(super) fn render_as(
    plan: TransformPlan,
    format: OutputFormat,
    quality: Option<u8>,
    shrink: u32,
    still: bool,
) -> Action {
    Action::Render {
        plan,
        format,
        quality,
        shrink,
        still,
        peak_bytes: 1 << 20,
    }
}

/// The asset every fixture key is for.
pub(super) const ASSET: Sha1Hex = Sha1Hex::from_bytes([0xab; 20]);

pub(super) fn options() -> ExecOptions {
    ExecOptions {
        limits: PlanLimits::default(),
        max_input_pixels: 1_000_000,
        compat: CompatPolicy::default(),
    }
}

pub(super) fn key_of(action: &Action) -> Sha256Hex {
    cache_key(&ASSET, action, &options())
}

/// The key of a fixed request. If this fails the byte layout changed:
/// bump `KEY_SCHEME` (every persisted entry is orphaned) and re-pin.
#[test]
fn key_layout_is_pinned() {
    assert_eq!(
        key_of(&render(&plan())).to_string(),
        "eb4e386ee019a18813646248b86e53975d3154980ee8e43b49f2cc3765f13001"
    );
}

/// The layout written out by hand for the simplest request, independent of the writer.
#[test]
fn original_key_matches_the_documented_layout() {
    let mut bytes = vec![3_u8]; // KEY_SCHEME
    bytes.extend(3_u32.to_le_bytes()); // RENDERER_VERSION
    bytes.extend([0xab; 20]); // the asset's SHA-1
    bytes.push(0); // Action::Passthrough
    bytes.extend(8192_u32.to_le_bytes()); // max_dimension
    bytes.extend((8192_u64 * 8192).to_le_bytes()); // max_pixels
    bytes.extend(1_000_000_u64.to_le_bytes()); // max_input_pixels
    assert_eq!(
        key_of(&Action::Passthrough).to_string(),
        hex::encode(sha2::Sha256::digest(&bytes))
    );
}

#[test]
fn the_render_budget_and_the_description_body_are_not_part_of_the_key() {
    let plan = plan();
    let mut cheaper = render(&plan);
    if let Action::Render { peak_bytes, .. } = &mut cheaper {
        *peak_bytes = 1;
    }
    assert_ne!(cheaper, render(&plan));
    assert_eq!(key_of(&render(&plan)), key_of(&cheaper));
    assert_eq!(
        key_of(&Action::Describe(Bytes::new())),
        key_of(&Action::Describe(Bytes::from_static(b"{}")))
    );
}
