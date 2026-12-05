//! [`Dihedral`]: the eight rotations and mirrorings of a rectangle.
//!
//! EXIF orientation, `or` and `flip` all compose into one element, so the
//! pipeline crops and resizes the stored pixels first and reorients only
//! the small resized result.

use image::metadata::Orientation;

use crate::params::{Flip, Rect, Rotation};
use crate::plan::Size;

/// `p ↦ flip(transpose?(p))`: optionally swap the axes, then mirror.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) struct Dihedral {
    transpose: bool,
    flip_x: bool,
    flip_y: bool,
}

impl Dihedral {
    pub(crate) const IDENTITY: Self = Self::new(false, false, false);

    const fn new(transpose: bool, flip_x: bool, flip_y: bool) -> Self {
        Self {
            transpose,
            flip_x,
            flip_y,
        }
    }

    /// The transform of an image [`Orientation`] (EXIF or `image`'s own).
    pub(crate) fn from_orientation(orientation: Orientation) -> Self {
        match orientation {
            Orientation::NoTransforms => Self::IDENTITY,
            Orientation::Rotate90 => Self::new(true, true, false),
            Orientation::Rotate180 => Self::new(false, true, true),
            Orientation::Rotate270 => Self::new(true, false, true),
            Orientation::FlipHorizontal => Self::new(false, true, false),
            Orientation::FlipVertical => Self::new(false, false, true),
            Orientation::Rotate90FlipH => Self::new(true, false, false),
            Orientation::Rotate270FlipH => Self::new(true, true, true),
        }
    }

    /// The equivalent [`Orientation`], for applying to pixels.
    pub(crate) fn to_orientation(self) -> Orientation {
        match (self.transpose, self.flip_x, self.flip_y) {
            (false, false, false) => Orientation::NoTransforms,
            (true, true, false) => Orientation::Rotate90,
            (false, true, true) => Orientation::Rotate180,
            (true, false, true) => Orientation::Rotate270,
            (false, true, false) => Orientation::FlipHorizontal,
            (false, false, true) => Orientation::FlipVertical,
            (true, false, false) => Orientation::Rotate90FlipH,
            (true, true, true) => Orientation::Rotate270FlipH,
        }
    }

    /// `or` and `flip`, in the order `flip_first` says.
    pub(crate) fn from_params(rotation: Rotation, flip: Flip, flip_first: bool) -> Self {
        let rotate = match rotation {
            Rotation::None => Self::IDENTITY,
            Rotation::Cw90 => Self::from_orientation(Orientation::Rotate90),
            Rotation::Cw180 => Self::from_orientation(Orientation::Rotate180),
            Rotation::Cw270 => Self::from_orientation(Orientation::Rotate270),
        };
        let mirror = Self::new(false, flip.horizontal, flip.vertical);
        if flip_first {
            mirror.then(rotate)
        } else {
            rotate.then(mirror)
        }
    }

    /// `self` followed by `next`.
    pub(crate) fn then(self, next: Self) -> Self {
        let (inner_x, inner_y) = if next.transpose {
            (self.flip_y, self.flip_x)
        } else {
            (self.flip_x, self.flip_y)
        };
        Self::new(
            self.transpose ^ next.transpose,
            next.flip_x ^ inner_x,
            next.flip_y ^ inner_y,
        )
    }

    /// The transform that undoes `self`.
    pub(crate) fn inverse(self) -> Self {
        if self.transpose {
            Self::new(true, self.flip_y, self.flip_x)
        } else {
            self
        }
    }

    /// `size` after the transform.
    pub(crate) fn size(self, size: Size) -> Size {
        size.transposed_if(self.transpose)
    }

    /// Where `rect` of a `space`-sized image lands after the transform.
    pub(crate) fn rect(self, rect: Rect, space: Size) -> Rect {
        let (mut out, space) = if self.transpose {
            let swapped = Rect {
                left: rect.top,
                top: rect.left,
                width: rect.height,
                height: rect.width,
            };
            (swapped, self.size(space))
        } else {
            (rect, space)
        };
        if self.flip_x {
            out.left = space
                .width
                .saturating_sub(out.left.saturating_add(out.width));
        }
        if self.flip_y {
            out.top = space
                .height
                .saturating_sub(out.top.saturating_add(out.height));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Orientation; 8] = [
        Orientation::NoTransforms,
        Orientation::Rotate90,
        Orientation::Rotate180,
        Orientation::Rotate270,
        Orientation::FlipHorizontal,
        Orientation::FlipVertical,
        Orientation::Rotate90FlipH,
        Orientation::Rotate270FlipH,
    ];

    /// Applies an orientation to a tiny image whose pixels are their own coordinates.
    fn pixels(orientation: Orientation) -> image::RgbImage {
        let mut image = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(3, 2, |x, y| {
            image::Rgb([u8::try_from(x).unwrap(), u8::try_from(y).unwrap(), 0])
        }));
        image.apply_orientation(orientation);
        image.to_rgb8()
    }

    #[test]
    fn rect_mapping_matches_pixel_orientation() {
        let space = Size::new(3, 2);
        for orientation in ALL {
            let oriented = pixels(orientation);
            let d = Dihedral::from_orientation(orientation);
            assert_eq!(d.to_orientation(), orientation);
            for (x, y) in [(0, 0), (2, 0), (1, 1)] {
                let r = d.rect(
                    Rect {
                        left: x,
                        top: y,
                        width: 1,
                        height: 1,
                    },
                    space,
                );
                let pixel = oriented.get_pixel(r.left, r.top).0;
                assert_eq!(
                    (u32::from(pixel[0]), u32::from(pixel[1])),
                    (x, y),
                    "{orientation:?}"
                );
            }
        }
    }

    #[test]
    fn composition_and_inverse() {
        for a in ALL.map(Dihedral::from_orientation) {
            assert_eq!(a.then(a.inverse()), Dihedral::IDENTITY);
            for b in ALL.map(Dihedral::from_orientation) {
                let mut image = image::DynamicImage::ImageRgb8(pixels(Orientation::NoTransforms));
                image.apply_orientation(a.to_orientation());
                image.apply_orientation(b.to_orientation());
                assert_eq!(image.to_rgb8(), pixels(a.then(b).to_orientation()));
            }
        }
    }
}
