//! JPEG: every JPEG decode and JPEG header read goes through `jpeg-decoder`,
//! so all paths see the same pixels. (zune-jpeg 0.5.15, `image`'s JPEG
//! decoder, wrongly decodes files with optimized Huffman tables.)
//!
//! Decoding at 1/2, 1/4 or 1/8 scale happens in the DCT domain: the decoder
//! skips most of the inverse transform, so a 4000 px photo resized to 800 px
//! never exists at full size. Cost: O(compressed bytes) entropy decoding plus
//! O(width × height / shrink²) IDCT, colour conversion and output, with
//! O(width × height / shrink²) memory.
//!
//! - `header.rs`: [`JpegHeader`], the header read and the decode.
//! - `frame.rs`: [`McuShape`], the frame header's sampling factors, which
//!   `jpeg-decoder` does not expose and the peak table needs.

mod frame;
mod header;

pub use frame::McuShape;
pub(crate) use header::JpegHeader;
