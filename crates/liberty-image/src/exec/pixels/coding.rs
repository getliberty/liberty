//! [`Coding`]: how a source is coded, as far as it changes what its
//! decoder holds, read from the container without decompressing anything.
//! JPEG codings come from the frame header (`jpeg.rs`).

use super::McuShape;
use crate::encode::SourceFormat;

/// How a source's pixels are coded, where that changes the decode peak
/// (`exec/cost`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Coding {
    /// Nothing beyond the sample layout: PNG (interlaced and palette ones
    /// too), TIFF, and sources that are never decoded.
    Plain,
    /// Sequential (baseline or extended) DCT JPEG with this MCU geometry.
    JpegSequential(McuShape),
    /// Progressive JPEG (SOF2): every component's DCT coefficients are
    /// held at full size whatever the decode scale.
    JpegProgressive(McuShape),
    /// Lossless JPEG (SOF3): full-size sample planes, no DCT scaling.
    JpegLossless,
    /// Lossy WebP (`VP8 `), with an alpha chunk when the layout has alpha.
    WebpLossy,
    /// Lossless WebP (`VP8L`).
    WebpLossless,
    /// Animated WebP: the canvas and one frame are held besides the output.
    WebpAnimated,
    /// GIF. The decoder holds a frame buffer as large as the frame
    /// rectangle, which may be larger than the logical screen.
    Gif {
        /// Pixels of the largest frame rectangle in the file.
        largest_frame: u64,
    },
}

/// The [`Coding`] of a PNG, GIF, WebP or TIFF (JPEG: see `JpegHeader`).
/// A container whose blocks end early yields what was found. O(container
/// blocks): every GIF frame descriptor is visited, skipping image data by
/// its sub-block lengths; O(1) memory.
pub(crate) fn container_coding(format: SourceFormat, bytes: &[u8]) -> Coding {
    match format {
        SourceFormat::Gif => Coding::Gif {
            largest_frame: gif_frames(bytes).largest,
        },
        SourceFormat::Webp => webp_coding(bytes),
        _ => Coding::Plain,
    }
}

/// What a walk over a GIF's blocks found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GifFrames {
    /// Image descriptors (saturating).
    pub(crate) count: u32,
    /// Pixels of the largest frame rectangle.
    pub(crate) largest: u64,
}

/// Bytes of a GIF colour table announced by a `packed` field.
fn color_table(packed: u8) -> usize {
    if packed & 0x80 == 0 {
        0
    } else {
        3 << ((packed & 7) + 1)
    }
}

/// Little-endian `u16` at `at`.
fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

/// Walks every block of a GIF: image descriptors are counted and measured,
/// extensions and image data skipped by their sub-block lengths. Stops at
/// the trailer, an unknown block or the end of the bytes. O(blocks).
pub(crate) fn gif_frames(bytes: &[u8]) -> GifFrames {
    let mut found = GifFrames {
        count: 0,
        largest: 0,
    };
    let Some(&packed) = bytes.get(10) else {
        return found;
    };
    let skip_sub_blocks = |mut at: usize| -> Option<usize> {
        loop {
            let len = usize::from(*bytes.get(at)?);
            at = at.checked_add(1 + len)?;
            if len == 0 {
                return Some(at);
            }
        }
    };
    let mut at = 13 + color_table(packed);
    loop {
        let next = match bytes.get(at) {
            Some(0x21) => skip_sub_blocks(at + 2),
            Some(0x2C) => {
                if let (Some(width), Some(height)) = (le16(bytes, at + 5), le16(bytes, at + 7)) {
                    found.count = found.count.saturating_add(1);
                    let pixels = u64::from(width) * u64::from(height);
                    found.largest = found.largest.max(pixels);
                }
                bytes
                    .get(at + 9)
                    .and_then(|&packed| skip_sub_blocks(at + 10 + color_table(packed) + 1))
            }
            _ => None,
        };
        match next {
            Some(next) => at = next,
            None => return found,
        }
    }
}

/// The WebP coding from the RIFF chunks: the `VP8X` animation flag, else
/// the first `VP8 ` (lossy) or `VP8L` (lossless) chunk. A file with
/// neither is taken as lossy (the decoder refuses it later). O(chunks).
pub(crate) fn webp_coding(bytes: &[u8]) -> Coding {
    let animated =
        bytes.get(12..16) == Some(b"VP8X") && bytes.get(20).is_some_and(|flags| flags & 0x02 != 0);
    if animated {
        return Coding::WebpAnimated;
    }
    webp_chunks(bytes)
        .find_map(|kind| match &kind {
            b"VP8L" => Some(Coding::WebpLossless),
            b"VP8 " => Some(Coding::WebpLossy),
            _ => None,
        })
        .unwrap_or(Coding::WebpLossy)
}

/// The kinds of a WebP's RIFF chunks, in order, until the bytes end or a
/// length points past them. O(1) per chunk.
pub(crate) fn webp_chunks(bytes: &[u8]) -> impl Iterator<Item = [u8; 4]> + '_ {
    let mut at = Some(12usize);
    std::iter::from_fn(move || {
        let here = at?;
        let kind: [u8; 4] = bytes.get(here..here.checked_add(4)?)?.try_into().ok()?;
        let len = u32::from_le_bytes(bytes.get(here + 4..here.checked_add(8)?)?.try_into().ok()?);
        // Chunks are padded to an even length.
        at = usize::try_from(len)
            .ok()
            .and_then(|len| here.checked_add(8)?.checked_add(len)?.checked_add(len & 1));
        Some(kind)
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    fn gif(frames: &[(u16, u16)]) -> Vec<u8> {
        let mut out = b"GIF89a\x02\0\x02\0\0\0\0".to_vec();
        for &(width, height) in frames {
            out.push(0x2C);
            out.extend_from_slice(&[0, 0, 0, 0]);
            out.extend_from_slice(&width.to_le_bytes());
            out.extend_from_slice(&height.to_le_bytes());
            // No local table; LZW minimum code size; one data sub-block.
            out.extend_from_slice(&[0, 2, 2, 0x4C, 0x01, 0]);
            // A comment extension between frames is skipped.
            out.extend_from_slice(&[0x21, 0xFE, 1, b'x', 0]);
        }
        out.push(0x3B);
        out
    }

    #[test]
    fn gif_walk_finds_every_frame_and_the_largest_rectangle() {
        let found = gif_frames(&gif(&[(2, 2), (3000, 2000), (5, 5)]));
        assert_eq!(
            found,
            GifFrames {
                count: 3,
                largest: 6_000_000
            }
        );
        assert_eq!(
            container_coding(SourceFormat::Gif, &gif(&[(1, 1)])),
            Coding::Gif { largest_frame: 1 }
        );
        assert_eq!(gif_frames(b"GIF89a").count, 0);
    }

    #[test]
    fn webp_coding_follows_the_chunks() {
        let riff = |chunks: &[u8]| {
            let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
            out.extend_from_slice(chunks);
            out
        };
        let lossy = riff(b"VP8 \x02\0\0\0xx");
        let lossless = riff(b"VP8L\x01\0\0\0x\0");
        let extended = riff(b"VP8X\x0a\0\0\0\x10\0\0\0\0\0\0\0\0\0ALPH\x01\0\0\0x\0VP8 \0\0\0\0");
        let animated = riff(b"VP8X\x0a\0\0\0\x02\0\0\0\0\0\0\0\0\0");
        assert_eq!(webp_coding(&lossy), Coding::WebpLossy);
        assert_eq!(webp_coding(&lossless), Coding::WebpLossless);
        assert_eq!(webp_coding(&extended), Coding::WebpLossy);
        assert_eq!(webp_coding(&animated), Coding::WebpAnimated);
    }
}
