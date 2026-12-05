//! [`PixelLayout`]: the header facts about samples that size a decode.

use crate::encode::SourceFormat;
use crate::exec::pixels::Coding;

/// How a source's samples are stored and coded, as its header gives them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PixelLayout {
    /// Channels per pixel, the wider of the stored and the decoded pixel:
    /// 1 grey, 2 grey and alpha, 3 colour, 4 colour and alpha (or CMYK).
    pub channels: u8,
    /// Bits per channel sample, the wider of stored and decoded: 8, 16 or
    /// 32 (float).
    pub bit_depth: u8,
    /// How the pixels are coded (progressive or lossless JPEG, the WebP
    /// kind, GIF frame sizes).
    pub coding: Coding,
}

impl PixelLayout {
    /// 8-bit RGB, plainly coded: the layout of a source without a readable
    /// header (never decoded).
    pub const RGB8: Self = Self {
        channels: 3,
        bit_depth: 8,
        coding: Coding::Plain,
    };

    pub(super) fn sample_bytes(self) -> u64 {
        u64::from(self.bit_depth.div_ceil(8))
    }

    pub(super) fn pixel_bytes(self) -> u64 {
        u64::from(self.channels) * self.sample_bytes()
    }

    /// Bytes per pixel of the 8-bit RGB or RGBA copy `decode` keeps of
    /// `format`'s decoder output, or 0 when that output already is one.
    /// JPEG output is always made RGB (CMYK and grey included).
    pub(super) fn copy_bytes(self, format: SourceFormat) -> u64 {
        let eight_bit = self.bit_depth == 8;
        match (format, self.channels) {
            (SourceFormat::Jpeg, 3) if eight_bit => 0,
            (SourceFormat::Jpeg, _) => 3,
            (_, 3 | 4) if eight_bit => 0,
            (_, 2 | 4) => 4,
            _ => 3,
        }
    }
}
