//! Pixel work: decoding (`decode`, with DCT downscaling; `jpeg`, every JPEG
//! header read and decode; `coding`, how a source is coded), crop and
//! resize, `crop=entropy`, orientation, colour management, effects, canvas
//! composition, and the render that chains them. What a render costs in
//! memory is `exec/cost`.

mod canvas;
mod coding;
mod color;
mod decode;
mod dihedral;
mod effects;
mod entropy;
mod jpeg;
mod render;
mod resize;

use super::MetadataIssues;

pub use coding::Coding;
pub(crate) use coding::{gif_frames, webp_chunks, webp_coding};
pub(crate) use color::to_srgb;
pub use decode::{Decoded, decode};
pub(crate) use decode::{image_decoder, layout_of, orientation_of};
pub(crate) use jpeg::JpegHeader;
pub use jpeg::McuShape;
pub use render::{Rendered, render};
pub(crate) use resize::crop_resize;
