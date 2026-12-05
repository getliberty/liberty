//! [`TransformParams`]: every transform parameter, typed.

use crate::encode::OutputFormat;

use crate::params::{ColorSpace, Crop, Decimal, Fit, Flip, Rect, Rgba, Rotation};

/// `dl`: the file name of an attachment response.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Download {
    /// `dl=` without a value: keep the asset's original file name.
    Original,
    /// `dl=<name>`: save as this name.
    Named(String),
}

impl Download {
    /// The state `dl`'s value names: empty means the original name.
    pub(crate) fn from_value(value: &str) -> Self {
        if value.is_empty() {
            Self::Original
        } else {
            Self::Named(value.to_owned())
        }
    }
}

/// The parsed transform parameters of one image request (see `parse.rs`).
///
/// `Default` is the empty query string: serve the image unchanged.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TransformParams {
    /// `w`: target width in CSS pixels.
    pub width: Option<u32>,
    /// `h`: target height in CSS pixels.
    pub height: Option<u32>,
    /// `min-w` (only honoured with `fit=crop`).
    pub min_width: Option<u32>,
    /// `max-w` (only honoured with `fit=crop`).
    pub max_width: Option<u32>,
    /// `min-h` (only honoured with `fit=crop`).
    pub min_height: Option<u32>,
    /// `max-h` (only honoured with `fit=crop`).
    pub max_height: Option<u32>,
    /// `rect`: source region, applied before everything else.
    pub rect: Option<Rect>,
    /// `fit`; `None` uses [`CompatPolicy::default_fit`](crate::compat::CompatPolicy).
    pub fit: Option<Fit>,
    /// `crop`; `None` behaves as [`Crop::Center`].
    pub crop: Option<Crop>,
    /// `fp-x`, 0.0–1.0.
    pub focal_x: Option<Decimal>,
    /// `fp-y`, 0.0–1.0.
    pub focal_y: Option<Decimal>,
    /// `auto=format`: negotiate the output format from `Accept`.
    pub auto_format: bool,
    /// `fm`.
    pub format: Option<OutputFormat>,
    /// `q`, 0–100.
    pub quality: Option<u8>,
    /// `dpr`, in (0, 5].
    pub dpr: Option<Decimal>,
    /// `bg`.
    pub background: Option<Rgba>,
    /// `blur`, 1–2000.
    pub blur: Option<u16>,
    /// `sharp`, 1–100.
    pub sharpen: Option<u8>,
    /// `flip`.
    pub flip: Flip,
    /// `or`.
    pub rotation: Rotation,
    /// `invert`.
    pub invert: bool,
    /// `sat`, −100–100 (Sanity documents only −100).
    pub saturation: Option<i8>,
    /// `pad`, 0–10000.
    pub pad: Option<u16>,
    /// `dl`: serve as an attachment.
    pub download: Option<Download>,
    /// `frame` (only `1`).
    pub frame: Option<u32>,
    /// `cs`.
    pub color_space: Option<ColorSpace>,
}

impl TransformParams {
    /// Whether `min-w`/`max-w`/`min-h`/`max-h` are present.
    pub fn has_size_bounds(&self) -> bool {
        self.min_width.is_some()
            || self.max_width.is_some()
            || self.min_height.is_some()
            || self.max_height.is_some()
    }
}
