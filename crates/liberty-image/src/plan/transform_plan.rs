//! [`TransformPlan`] and the parts it is made of (sizes, crop window, effects, limits).

use liberty_core::Limits;

use crate::params::{Flip, Rect, Rgba, Rotation};

/// A size in pixels; both sides are ≥ 1 in every plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Size {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl Size {
    /// A size from width and height.
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// The size with width and height swapped when `swap` is set.
    pub(crate) const fn transposed_if(self, swap: bool) -> Self {
        if swap {
            Self::new(self.height, self.width)
        } else {
            self
        }
    }
}

/// A pixel offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Point {
    /// Horizontal offset.
    pub x: u32,
    /// Vertical offset.
    pub y: u32,
}

/// Where a crop window sits inside the oriented source region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowPosition {
    /// A fixed top-left corner.
    At(Point),
    /// Chosen at execution time by maximum entropy (`crop=entropy`); the
    /// window slides along the axis on which it is smaller than the region.
    Entropy,
}

/// The part of the oriented source region that is kept before resizing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CropWindow {
    /// Window size in oriented source pixels.
    pub size: Size,
    /// Window position.
    pub position: WindowPosition,
}

/// Pixel effects applied after resizing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Effects {
    /// `blur`, 1–2000.
    pub blur: Option<u16>,
    /// `sharp`, 1–100.
    pub sharpen: Option<u8>,
    /// `invert`.
    pub invert: bool,
    /// `sat` (and `cs=b-w` as −100).
    pub saturation: Option<i8>,
}

impl Effects {
    /// Whether no effect is requested.
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }

    /// Gaussian sigma of `blur`: 1–2000 → 0.05–100.
    pub(crate) fn blur_sigma(blur: u16) -> f32 {
        f32::from(blur) / 20.0
    }

    /// Unsharp-mask sigma of `sharp`: 1–100 → 0.52–2.5.
    pub(crate) fn sharpen_sigma(sharpen: u8) -> f32 {
        0.5 + f32::from(sharpen) / 50.0
    }

    /// Kernel radius of `sharp`: ⌈3σ⌉. O(1).
    pub(crate) fn sharpen_radius(sharpen: u8) -> u32 {
        (3 * (25 + u32::from(sharpen))).div_ceil(50)
    }

    /// The work the effects cost on a `resize` output, in the unit of
    /// `PlanLimits::max_effect_cost`: output pixels × the unsharp mask's
    /// kernel radius (a Gaussian convolution, O(pixels × radius)). Blur is
    /// free here: `fast_blur` is a sliding box blur, O(pixels) whatever σ,
    /// already bounded by the output size. O(1).
    pub fn cost(&self, resize: Size) -> u64 {
        let pixels = u64::from(resize.width) * u64::from(resize.height);
        self.sharpen.map_or(0, |sharpen| {
            pixels.saturating_mul(u64::from(Self::sharpen_radius(sharpen)))
        })
    }
}

/// Safety limits applied while planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlanLimits {
    /// Largest output width or height; larger outputs are scaled down
    /// proportionally (imgix/Sanity clamp at 8192).
    pub max_dimension: u32,
    /// Largest output area in pixels (memory and encode-time budget). The
    /// default allows a full 8192×8192 canvas; deployments may lower it.
    pub max_pixels: u64,
    /// Largest work of one `blur` or `sharp`: resized pixels × kernel radius
    /// (the radius is ⌈3σ⌉ of the effect's Gaussian). A costlier
    /// effect is weakened to fit or rejected, per `CompatPolicy::out_of_range`.
    pub max_effect_cost: u64,
}

impl Default for PlanLimits {
    fn default() -> Self {
        Self {
            max_dimension: 8192,
            max_pixels: 8192 * 8192,
            max_effect_cost: Limits::DEFAULT.image.max_effect_cost,
        }
    }
}

/// What happens to the source colour profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorMode {
    /// Convert to sRGB and drop the profile. The default.
    #[default]
    Srgb,
    /// Keep the source pixels and embed the source profile (`cs=origin`)
    /// where the output format can carry one (JPEG, PNG).
    Origin,
}

/// A fully resolved transform: every size and offset is decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TransformPlan {
    /// Region of the (EXIF-oriented) source to use (`rect`, clipped to the image).
    pub source: Rect,
    /// Rotation applied to the region (`or`).
    pub rotation: Rotation,
    /// Mirroring (`flip`).
    pub flip: Flip,
    /// Mirror before rotating (see `CompatPolicy::orientation_order`).
    pub flip_first: bool,
    /// Crop window inside the oriented region; `None` keeps the whole region.
    pub window: Option<CropWindow>,
    /// Size of the oriented, windowed region after resizing.
    pub resize: Size,
    /// Final output size; at least `resize` (larger for `fill`, `fillmax`, `pad`).
    pub canvas: Size,
    /// Top-left corner of the resized image on the canvas.
    pub offset: Point,
    /// Canvas colour outside the image (`bg` or the policy default); `None` is transparent.
    pub fill: Option<Rgba>,
    /// `bg`: flattening colour for transparent pixels.
    pub background: Option<Rgba>,
    /// Effects applied to the resized image.
    pub effects: Effects,
    /// Colour profile handling (`cs`).
    pub color: ColorMode,
}

impl TransformPlan {
    /// Size of the region after rotation, before the crop window.
    pub fn oriented_size(&self) -> Size {
        Size::new(self.source.width, self.source.height).transposed_if(self.rotation.swaps_axes())
    }

    /// Whether the plan leaves a `width`×`height` source pixel-for-pixel unchanged.
    pub fn is_identity(&self, width: u32, height: u32) -> bool {
        let unchanged = Size::new(width, height);
        self.source == Rect::full(width, height)
            && self.rotation == Rotation::None
            && self.flip == Flip::default()
            && self.window.is_none()
            && self.resize == unchanged
            && self.canvas == unchanged
            && self.background.is_none()
            && self.effects.is_none()
    }

    /// The largest decode shrink factor (1, 2, 4 or 8) that still leaves at
    /// least `resize` pixels of source content on both axes, so a JPEG can be
    /// decoded with DCT scaling without losing output resolution.
    pub fn max_shrink(&self) -> u32 {
        let content = self
            .window
            .map_or(self.oriented_size(), |window| window.size);
        let ratio = (content.width / self.resize.width.max(1))
            .min(content.height / self.resize.height.max(1));
        [8, 4, 2].into_iter().find(|&d| d <= ratio).unwrap_or(1)
    }
}
