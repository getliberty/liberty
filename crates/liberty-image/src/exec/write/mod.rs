//! Output encoders: JPEG, PNG, GIF, WebP, AVIF and the `fm=json` description.

mod avif;
mod encode;
mod jpeg;
mod json;
mod lossless;
mod webp;

pub use avif::encode as encode_avif;
pub use encode::encode;
pub(crate) use json::describe;
