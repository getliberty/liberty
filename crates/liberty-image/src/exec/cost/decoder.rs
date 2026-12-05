//! The decoder rows of the peak table: what one decode holds at its peak,
//! per format and [`Coding`], from header facts only.

use super::{DecodeShape, FIXED_OVERHEAD};
use crate::encode::SourceFormat;
use crate::exec::pixels::{Coding, McuShape};

/// Bytes of the DCT coefficients of one 8×8 block (64 `i16`).
const COEFFICIENT_BLOCK_BYTES: u64 = 128;

/// `jpeg-decoder` hands rows of coefficients to one worker thread per
/// component through an unbounded channel when its output is wider than
/// this (`select_worker` compares width × width with 128²). The entropy
/// decoder can run ahead of the workers, so every coefficient row of the
/// frame may wait in the channel at once: flat images, whose blocks are
/// cheap to entropy-decode, measurably fill it.
const THREADED_MIN_OUTPUT_WIDTH: u64 = 128;

/// Lossless JPEG, bytes per full-size pixel per component while the scan
/// is decoded: the `u16` result and the `i32` difference of each sample.
const LOSSLESS_SCAN_BYTES: u64 = 6;

/// Lossless JPEG with more than one component, bytes per full-size pixel
/// per component: `jpeg-decoder` reserves the difference buffer of the
/// first component only (`vec![Vec::with_capacity(n); k]` clones without
/// capacity), so the others grow by doubling to under twice their length,
/// and one of them is copied while it grows: `u16` result (2) + grown
/// difference (≤ 8), plus one reallocation (4) and the first component's
/// exact buffer (4) over all components, bounded by 10 per component.
const LOSSLESS_GROWN_SCAN_BYTES: u64 = 10;

/// Animated WebP, bytes per canvas pixel besides the output: the canvas
/// (RGBA, 4) and one frame (at most the canvas): its RGBA buffer (4), the
/// lossy decoder's state (4) and an alpha plane decoded through a
/// lossless ARGB frame (5).
const WEBP_ANIMATED_BYTES: u64 = 17;

/// Lossy WebP working bytes per pixel: YUV planes padded to macroblocks
/// and the decoder's per-row state (measured 3.3).
const WEBP_LOSSY_BYTES: u64 = 4;

/// Lossy WebP alpha chunk, bytes per pixel: decoded through a
/// lossless ARGB frame (4) into an alpha plane (1).
const WEBP_ALPHA_BYTES: u64 = 5;

/// GIF, bytes per pixel of the larger of the screen and the largest frame:
/// palette indices (1) and the RGBA frame buffer `image` reads a frame
/// into when it does not cover the screen exactly (4).
const GIF_FRAME_BYTES: u64 = 5;

impl DecodeShape {
    /// The estimated peak heap of decoding at `1 / shrink` (DCT-coded JPEG;
    /// other sources decode at full size). Saturates instead of
    /// overflowing. O(1).
    pub(crate) fn peak_bytes(&self, shrink: u32) -> u64 {
        let layout = self.layout;
        let shrink = u64::from(
            self.shrinks()
                .iter()
                .copied()
                .filter(|&listed| listed <= shrink)
                .fold(1, u32::max),
        );
        let (width, height) = (u64::from(self.width), u64::from(self.height));
        let full = width.saturating_mul(height);
        let pixels = width
            .div_ceil(shrink)
            .saturating_mul(height.div_ceil(shrink));
        let output = pixels.saturating_mul(layout.pixel_bytes());
        let copy = pixels.saturating_mul(layout.copy_bytes(self.format));
        let channels = u64::from(layout.channels);
        let working = match (self.format, layout.coding) {
            (SourceFormat::Jpeg, Coding::JpegLossless) => {
                let per_component = if channels > 1 {
                    LOSSLESS_GROWN_SCAN_BYTES
                } else {
                    LOSSLESS_SCAN_BYTES
                };
                full.saturating_mul(channels * per_component)
            }
            (SourceFormat::Jpeg, Coding::JpegSequential(mcu) | Coding::JpegProgressive(mcu)) => {
                self.dct_bytes(mcu, shrink)
            }
            (SourceFormat::Gif, Coding::Gif { largest_frame }) => {
                pixels.max(largest_frame).saturating_mul(GIF_FRAME_BYTES)
            }
            (SourceFormat::Gif, _) => pixels.saturating_mul(GIF_FRAME_BYTES),
            (SourceFormat::Webp, Coding::WebpAnimated) => {
                pixels.saturating_mul(WEBP_ANIMATED_BYTES)
            }
            (SourceFormat::Webp, Coding::WebpLossless) if channels == 4 => 0,
            (SourceFormat::Webp, Coding::WebpLossless) => pixels.saturating_mul(4),
            (SourceFormat::Webp, _) => {
                let alpha = if channels == 4 { WEBP_ALPHA_BYTES } else { 0 };
                pixels.saturating_mul(WEBP_LOSSY_BYTES + alpha)
            }
            (SourceFormat::Tiff, _) => output,
            _ => 0,
        };
        working
            .saturating_add(output)
            .saturating_add(copy)
            .saturating_add(FIXED_OVERHEAD)
    }

    /// What a DCT-coded JPEG decode holds besides its output at
    /// `1 / shrink`: coefficients (a progressive decode keeps every one
    /// until its last scan; rows also queue for the decoder's workers) and
    /// the component planes. Saturates. O(1).
    fn dct_bytes(&self, mcu: McuShape, shrink: u64) -> u64 {
        let layout = self.layout;
        let (width, height) = (u64::from(self.width), u64::from(self.height));
        let blocks = mcu.frame_blocks(width, height);
        let held = u64::from(matches!(layout.coding, Coding::JpegProgressive(_)));
        let queued = u64::from(width.div_ceil(shrink) > THREADED_MIN_OUTPUT_WIDTH);
        let coefficients = blocks
            .saturating_mul(COEFFICIENT_BLOCK_BYTES)
            .saturating_mul(held + queued);
        let side = 8 / shrink;
        let planes = blocks
            .saturating_mul(side * side)
            .saturating_mul(layout.sample_bytes());
        coefficients.saturating_add(planes)
    }
}
