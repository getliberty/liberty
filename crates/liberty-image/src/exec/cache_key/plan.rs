//! The canonical encoding of plan types.

use super::key::{CanonicalKey, KeyWriter, key_fields};
use crate::encode::OutputFormat;
use crate::params::{Flip, Rect, Rgba, Rotation};
use crate::plan::{ColorMode, CropWindow, Effects, Point, Size, TransformPlan, WindowPosition};

impl CanonicalKey for OutputFormat {
    fn write_key(&self, key: &mut KeyWriter) {
        match self {
            Self::Jpeg { progressive } => {
                key.u8(0);
                progressive.write_key(key);
            }
            Self::Png => key.u8(1),
            Self::Webp => key.u8(2),
            Self::Avif => key.u8(3),
            Self::Gif => key.u8(4),
            Self::Json => key.u8(5),
        }
    }
}

impl CanonicalKey for Rotation {
    fn write_key(&self, key: &mut KeyWriter) {
        key.u8(match self {
            Self::None => 0,
            Self::Cw90 => 1,
            Self::Cw180 => 2,
            Self::Cw270 => 3,
        });
    }
}

impl CanonicalKey for CropWindow {
    fn write_key(&self, key: &mut KeyWriter) {
        let Self { size, position } = self;
        size.write_key(key);
        match position {
            WindowPosition::At(point) => {
                key.u8(0);
                point.write_key(key);
            }
            WindowPosition::Entropy => key.u8(1),
        }
    }
}

impl CanonicalKey for ColorMode {
    fn write_key(&self, key: &mut KeyWriter) {
        key.u8(match self {
            Self::Srgb => 0,
            Self::Origin => 1,
        });
    }
}

key_fields! {
    TransformPlan {
        source,
        rotation,
        flip,
        flip_first,
        window,
        resize,
        canvas,
        offset,
        fill,
        background,
        effects,
        color,
    }
    Rect { left, top, width, height }
    Size { width, height }
    Point { x, y }
    Flip { horizontal, vertical }
    Rgba { r, g, b, a }
    Effects { blur, sharpen, invert, saturation }
}
