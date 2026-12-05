//! Positioning: where a crop window sits in the region (`crop=`, `fp-x`,
//! `fp-y`) and where the image sits on a larger canvas.

use crate::params::{Crop, Decimal, HorizontalEdge, VerticalEdge};

use super::{Point, Size, WindowPosition};

/// A focal point in fractions of the region (`fp-x`, `fp-y`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Focal {
    pub(super) x: Decimal,
    pub(super) y: Decimal,
}

/// Places a `window` inside a `region` according to `crop`.
pub(super) fn place_window(crop: Crop, focal: Focal, region: Size, window: Size) -> WindowPosition {
    let free_x = region.width.saturating_sub(window.width);
    let free_y = region.height.saturating_sub(window.height);
    match crop {
        Crop::Entropy => WindowPosition::Entropy,
        Crop::FocalPoint => WindowPosition::At(Point {
            x: around(focal.x, region.width, window.width),
            y: around(focal.y, region.height, window.height),
        }),
        Crop::Center | Crop::Edges { .. } => WindowPosition::At(align(crop, free_x, free_y)),
    }
}

/// Aligns content inside free space: edges from `crop`, centred otherwise.
pub(super) fn align(crop: Crop, free_x: u32, free_y: u32) -> Point {
    let (horizontal, vertical) = match crop {
        Crop::Edges {
            horizontal,
            vertical,
        } => (horizontal, vertical),
        _ => (None, None),
    };
    Point {
        x: match horizontal {
            Some(HorizontalEdge::Left) => 0,
            Some(HorizontalEdge::Right) => free_x,
            None => free_x / 2,
        },
        y: match vertical {
            Some(VerticalEdge::Top) => 0,
            Some(VerticalEdge::Bottom) => free_y,
            None => free_y / 2,
        },
    }
}

/// The offset of a `window`-long span centred on `fraction × length`, kept inside `length`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "clamped to `max_start`, a u32"
)]
fn around(fraction: Decimal, length: u32, window: u32) -> u32 {
    let scale = u64::from(Decimal::SCALE);
    let center2 = u64::from(length) * u64::from(fraction.micros()) * 2 / scale;
    let start = center2.saturating_sub(u64::from(window)) / 2;
    let max_start = u64::from(length.saturating_sub(window));
    start.min(max_start) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const CENTER: Focal = Focal {
        x: Decimal::HALF,
        y: Decimal::HALF,
    };

    #[test]
    fn focal_point_centres_and_clamps() {
        let region = Size::new(1000, 100);
        let window = Size::new(100, 100);
        let at = |x: u32| {
            let focal = Focal {
                x: Decimal::from_micros(x),
                y: Decimal::HALF,
            };
            place_window(Crop::FocalPoint, focal, region, window)
        };
        assert_eq!(at(500_000), WindowPosition::At(Point { x: 450, y: 0 }));
        assert_eq!(at(0), WindowPosition::At(Point { x: 0, y: 0 }));
        assert_eq!(at(1_000_000), WindowPosition::At(Point { x: 900, y: 0 }));
        assert_eq!(at(20_000), WindowPosition::At(Point { x: 0, y: 0 }));
    }

    #[test]
    fn edges_anchor_and_centre_missing_axis() {
        let crop = Crop::Edges {
            horizontal: Some(HorizontalEdge::Right),
            vertical: None,
        };
        let placed = place_window(crop, CENTER, Size::new(300, 200), Size::new(100, 100));
        assert_eq!(placed, WindowPosition::At(Point { x: 200, y: 50 }));
    }
}
