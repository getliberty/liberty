//! [`DecodeShape`] and the admission of one decode within a byte budget
//! ([`DecodeShape::admit`]), with the budget it is admitted against.

use super::PixelLayout;
use crate::encode::SourceFormat;
use crate::exec::ExecError;
use crate::exec::pixels::Coding;

/// Decoder tables and row buffers, whatever the image size.
pub(super) const FIXED_OVERHEAD: u64 = 1 << 20;

/// Bytes of one 8-bit RGBA pixel, the widest pixel `decode` keeps.
const BUDGET_BYTES_PER_PIXEL: u64 = 4;

/// The largest estimated peak heap one decode may have under a pixel limit
/// of `max_pixels`: one 8-bit RGBA frame of that many pixels, plus the
/// decoder tables. O(1). The server's process-wide decode memory must hold
/// at least this much, or such a decode could never run.
pub fn decode_budget(max_pixels: u64) -> u64 {
    max_pixels
        .saturating_mul(BUDGET_BYTES_PER_PIXEL)
        .saturating_add(FIXED_OVERHEAD)
}

/// The DCT shrinks `jpeg-decoder` implements, smallest first.
const JPEG_SHRINKS: [u32; 4] = [1, 2, 4, 8];

/// What a decode will do: its shrink and its estimated peak heap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DecodeCost {
    /// The decode scale divisor: 1, 2, 4 or 8 (DCT-coded JPEG), else 1.
    pub shrink: u32,
    /// The estimated peak heap of the decode, in bytes.
    pub peak_bytes: u64,
}

/// The header facts that size a decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DecodeShape {
    pub(crate) format: SourceFormat,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) layout: PixelLayout,
}

impl DecodeShape {
    /// The shrinks the decoder can apply: the DCT scales for a DCT-coded
    /// JPEG, else full size only (lossless JPEG ignores the scale).
    pub(super) fn shrinks(&self) -> &'static [u32] {
        if self.format == SourceFormat::Jpeg && self.layout.coding != Coding::JpegLossless {
            &JPEG_SHRINKS
        } else {
            &JPEG_SHRINKS[..1]
        }
    }

    /// The decode at `shrink`, or at the smallest larger shrink the decoder
    /// can apply, whose estimate fits `budget` (shrink-on-load: fewer
    /// source pixels instead of a refusal). Refuses with
    /// [`ExecError::MemoryLimit`] when even the largest shrink does not
    /// fit. O(1).
    pub(crate) fn admit(&self, shrink: u32, budget: u64) -> Result<DecodeCost, ExecError> {
        let shrinks = self.shrinks();
        let start = shrinks
            .iter()
            .copied()
            .filter(|&listed| listed <= shrink)
            .fold(1, u32::max);
        let mut needed = self.peak_bytes(start);
        for &candidate in shrinks.iter().filter(|&&listed| listed >= start) {
            needed = self.peak_bytes(candidate);
            if needed <= budget {
                return Ok(DecodeCost {
                    shrink: candidate,
                    peak_bytes: needed,
                });
            }
        }
        Err(ExecError::MemoryLimit {
            needed,
            limit: budget,
        })
    }
}
