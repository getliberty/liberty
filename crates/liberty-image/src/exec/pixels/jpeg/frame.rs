//! [`FrameHeader`]: the frame header (SOF) of a JPEG, with the sampling
//! factors `jpeg-decoder` parses but does not expose.
//!
//! The walk must find the frame header the decoder decodes, or the peak
//! table sizes another image (a hostile file can hide a fake one where only
//! a different walk would look). So it walks markers exactly as
//! `jpeg-decoder` 0.3.2 does (`Decoder::read_marker` and the segment
//! lengths of `parser.rs`), and its caller checks the result against the
//! decoder's own `info()` as well (`header.rs`).

/// The MCU geometry of a DCT-coded JPEG frame, which sizes the decoder's
/// per-component block buffers (chroma subsampling makes them smaller).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct McuShape {
    /// The largest horizontal sampling factor: an MCU is 8 × this pixels wide.
    pub width: u8,
    /// The largest vertical sampling factor: an MCU is 8 × this pixels high.
    pub height: u8,
    /// 8×8 blocks per MCU over all components (the sum of each component's
    /// horizontal × vertical factor).
    pub blocks: u8,
}

impl McuShape {
    /// 8×8 blocks the decoder holds per component plane set for a
    /// `width`×`height` frame: whole MCUs, every component. O(1).
    pub(crate) fn frame_blocks(self, width: u64, height: u64) -> u64 {
        let across = width.div_ceil(8 * u64::from(self.width.max(1)));
        let down = height.div_ceil(8 * u64::from(self.height.max(1)));
        across
            .saturating_mul(down)
            .saturating_mul(u64::from(self.blocks))
    }
}

/// The facts of a frame header the peak table needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameHeader {
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) components: u8,
    pub(crate) mcu: McuShape,
}

/// Why no frame header could be read, typed so the caller refuses the
/// source instead of sizing it from a guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum FrameError {
    /// The data ends, or an end-of-image marker comes, before a frame
    /// header.
    #[error("no frame header before the end of the data")]
    Missing,
    /// A segment's length is shorter than its own length field.
    #[error("a marker segment claims a length of {length}, below 2")]
    Length { length: u16 },
    /// A component's sampling factor is outside 1–4 (the decoder refuses
    /// it too).
    #[error("sampling factors {horizontal}×{vertical} are outside 1 to 4")]
    Sampling { horizontal: u8, vertical: u8 },
}

/// Start-of-frame markers: `0xC0`–`0xCF` except DHT (`C4`), JPG (`C8`) and
/// DAC (`CC`).
fn is_frame_header(marker: u8) -> bool {
    matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC)
}

/// Markers without a length field: TEM, RST0–7, SOI and EOI
/// (`Marker::has_length`).
fn has_length(marker: u8) -> bool {
    !matches!(marker, 0x01 | 0xD0..=0xD9)
}

/// The first frame header the decoder would read in `bytes`. O(header
/// bytes): every segment before the frame is skipped by its length, and
/// bytes between segments are scanned for the next `FF`, as the decoder
/// does.
pub(crate) fn frame_header(bytes: &[u8]) -> Result<FrameHeader, FrameError> {
    let byte = |at: usize| bytes.get(at).copied().ok_or(FrameError::Missing);
    if bytes.get(..2) != Some(&[0xFF, 0xD8]) {
        return Err(FrameError::Missing);
    }
    let mut at = 2;
    loop {
        // Anything up to the next `FF` is skipped (libjpeg tolerates it).
        while byte(at)? != 0xFF {
            at += 1;
        }
        at += 1;
        // Fill bytes: any number of `FF` before the marker code.
        let mut marker = byte(at)?;
        at += 1;
        while marker == 0xFF {
            marker = byte(at)?;
            at += 1;
        }
        // `FF 00` is a stuffed data byte, not a marker.
        if marker == 0x00 {
            continue;
        }
        if marker == 0xD9 {
            return Err(FrameError::Missing);
        }
        if !has_length(marker) {
            continue;
        }
        let length = u16::from_be_bytes([byte(at)?, byte(at + 1)?]);
        if length < 2 {
            return Err(FrameError::Length { length });
        }
        if is_frame_header(marker) {
            return parse_frame(
                bytes
                    .get(at + 2..at + usize::from(length))
                    .ok_or(FrameError::Missing)?,
            );
        }
        at += usize::from(length);
    }
}

/// A frame header's body after its length: precision, height, width,
/// component count, then (id, sampling factors, table) per component.
fn parse_frame(body: &[u8]) -> Result<FrameHeader, FrameError> {
    let field = |at: usize| body.get(at).copied().ok_or(FrameError::Missing);
    let height = u16::from_be_bytes([field(1)?, field(2)?]);
    let width = u16::from_be_bytes([field(3)?, field(4)?]);
    let components = field(5)?;
    let table = body
        .get(6..6 + 3 * usize::from(components))
        .ok_or(FrameError::Missing)?;
    let mut mcu = McuShape {
        width: 1,
        height: 1,
        blocks: 0,
    };
    for &[_, sampling, _] in table.as_chunks::<3>().0 {
        let (horizontal, vertical) = (sampling >> 4, sampling & 0x0F);
        if !(1..=4).contains(&horizontal) || !(1..=4).contains(&vertical) {
            return Err(FrameError::Sampling {
                horizontal,
                vertical,
            });
        }
        mcu.width = mcu.width.max(horizontal);
        mcu.height = mcu.height.max(vertical);
        // At most 4 components of 16 blocks each.
        mcu.blocks += horizontal * vertical;
    }
    Ok(FrameHeader {
        width,
        height,
        components,
        mcu,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame header segment (SOF2) of a 16×16 image.
    fn sof(components: &[(u8, u8)]) -> Vec<u8> {
        let count = u8::try_from(components.len()).unwrap();
        let mut out = vec![0xFF, 0xC2, 0, 8 + 3 * count, 8, 0, 16, 0, 16, count];
        for (id, &(horizontal, vertical)) in (1..).zip(components) {
            out.extend_from_slice(&[id, (horizontal << 4) | vertical, 0]);
        }
        out
    }

    fn jpeg(segments: &[&[u8]]) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        for segment in segments {
            out.extend_from_slice(segment);
        }
        out
    }

    #[test]
    fn reads_the_sampling_factors_past_other_segments() {
        let app = [0xFF, 0xE0, 0, 4, b'J', b'F'];
        let yuv420 = frame_header(&jpeg(&[&app, &sof(&[(2, 2), (1, 1), (1, 1)])])).unwrap();
        assert_eq!(
            yuv420.mcu,
            McuShape {
                width: 2,
                height: 2,
                blocks: 6
            }
        );
        assert_eq!(
            (yuv420.width, yuv420.height, yuv420.components),
            (16, 16, 3)
        );
        // 32×32 px: 2×2 MCUs of 6 blocks.
        assert_eq!(yuv420.mcu.frame_blocks(32, 32), 24);
        let grey = frame_header(&jpeg(&[&sof(&[(1, 1)])])).unwrap();
        assert_eq!(grey.mcu.frame_blocks(17, 8), 3);
    }

    #[test]
    fn stuffing_and_stray_bytes_are_skipped_as_the_decoder_skips_them() {
        // `FF 00` then `00 0C`: read as a marker with a length, it would
        // jump 12 bytes, into the comment, onto a fake frame header with
        // no components. The decoder reads `FF 00` as stuffing, scans to
        // the comment marker and skips the comment by its length.
        let fake = sof(&[]);
        let mut comment = vec![0xFF, 0xFE, 0, 2 + 6 + 10, 1, 2, 3, 4, 5, 6];
        comment.extend_from_slice(&fake);
        let real = sof(&[(1, 1), (1, 1), (1, 1), (1, 1)]);
        let bytes = jpeg(&[&[0xFF, 0x00, 0x00, 0x0C], &comment, &[0xFF, 0xFF], &real]);
        let frame = frame_header(&bytes).unwrap();
        assert_eq!(frame.components, 4);
        assert_eq!(frame.mcu.blocks, 4);
    }

    #[test]
    fn a_header_it_cannot_trust_is_a_typed_refusal() {
        assert_eq!(
            frame_header(&jpeg(&[&sof(&[(5, 1)])])),
            Err(FrameError::Sampling {
                horizontal: 5,
                vertical: 1
            })
        );
        assert_eq!(
            frame_header(&jpeg(&[&sof(&[(1, 0)])])),
            Err(FrameError::Sampling {
                horizontal: 1,
                vertical: 0
            })
        );
        assert_eq!(
            frame_header(&jpeg(&[&[0xFF, 0xD9], &sof(&[(1, 1)])])),
            Err(FrameError::Missing)
        );
        assert_eq!(
            frame_header(&jpeg(&[&[0xFF, 0xE1, 0, 1]])),
            Err(FrameError::Length { length: 1 })
        );
        assert_eq!(frame_header(&[0xFF, 0xD8, 0xFF]), Err(FrameError::Missing));
    }
}
