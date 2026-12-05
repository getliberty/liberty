//! The peak table: how much heap one render holds at its peak, from header
//! facts and the plan only, and the admission check that picks a JPEG
//! shrink within a byte budget ([`DecodeShape::admit`]).
//!
//! This is the one home of the transform's memory model. `decode` refuses
//! a source whose decode estimate is over the per-request budget before
//! any decoder allocates, and `prepare` hands the whole render's estimate
//! ([`RenderShape::peak_bytes`]) to the server
//! ([`Action::Render`](crate::exec::Action::Render) `peak_bytes`), which
//! weighs it against the process-wide `decode_memory_bytes`.
//!
//! Every term is an upper bound on a buffer held at once, and every row is
//! checked against the measured peak heap in
//! `tests/it/decode_safety/{peak,render_peak}.rs`. A
//! term may only be tightened with a new measurement.
//!
//! # Decoders (`decoder.rs`), per decoded pixel unless stated
//!
//! | Decoder | Held at the peak |
//! |---|---|
//! | JPEG (`jpeg-decoder`), baseline | component planes at the shrink; output; RGB copy unless 8-bit RGB; when the output is wider than 128 px, every block's DCT coefficients (128 B per 8×8 block at full size), which may all wait in the decoder's unbounded channel to its worker threads |
//! | JPEG, progressive (SOF2) | as baseline, plus a second full set of coefficients, held until the last scan, at any shrink |
//! | JPEG, lossless (SOF3) | no shrink; per full-size pixel and component: `u16` result and `i32` difference (6 B; 10 B with more than one component, whose difference buffers grow by doubling) |
//! | PNG (`png`), plain, interlaced or palette | output (palette: expanded); copy unless 8-bit RGB(A) |
//! | GIF (`gif`) | per pixel of the larger of the screen and the largest frame: indices (1 B) and the frame buffer (4 B); RGBA output |
//! | WebP (`image-webp`), lossless | ARGB frame (4 B) unless decoded in place (with alpha); output |
//! | WebP, lossy | YUV planes and decoder state (4 B); with alpha, the alpha chunk through an ARGB frame (5 B); output |
//! | WebP, animated | canvas (4 B) and one frame (13 B); RGBA output |
//! | TIFF (`tiff`), strips or tiles, any compression | the stored samples (CMYK: 4 B); output; copy |
//!
//! Plus [`FIXED_OVERHEAD`] for Huffman, quantisation and zlib tables and
//! row buffers. The layout is the wider of the stored and the decoded
//! pixel ([`PixelLayout`]).
//!
//! # Render stages (`render.rs`)
//!
//! See [`RenderShape`]: the render's peak is the largest of its stages,
//! each the sum of the buffers alive during it.

mod decoder;
mod layout;
mod render;
mod shape;
#[cfg(test)]
mod tests;

pub use layout::PixelLayout;
pub(crate) use render::RenderShape;
pub use shape::DecodeCost;
pub(crate) use shape::DecodeShape;
use shape::FIXED_OVERHEAD;
pub use shape::decode_budget;
