//! What the transform parameters mean, as typed values.
//!
//! ## Modules
//!
//! - `transform`: [`TransformParams`], every parameter typed, and [`Download`].
//! - `color`: the `bg` colour, [`Rgba`].
//! - `rect`: pixel rectangles ([`Rect`]) and the `rect` parameter.

mod color;
mod rect;
mod transform;

pub use color::Rgba;
pub use rect::Rect;
pub use transform::{Download, TransformParams};
