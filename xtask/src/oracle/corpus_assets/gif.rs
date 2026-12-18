//! An animated GIF encoder for tiny images: a two-colour palette, each
//! frame one colour, looping forever. The LZW data clears its table every
//! two codes, so codes stay three bits wide and no table is kept: a valid
//! stream any decoder reads, O(pixels).

use anyhow::Context as _;

use super::bits::Bits;

/// LZW minimum code size for a two-colour palette (GIF's least is 2).
const MIN_CODE_SIZE: u8 = 2;
const CLEAR: u32 = 1 << MIN_CODE_SIZE;
const END: u32 = CLEAR + 1;
/// Code width after a clear: one more than the minimum code size.
const WIDTH: u32 = MIN_CODE_SIZE as u32 + 1;

/// The GIF of `frames` (each a palette index filling the whole
/// `width`×`height` frame), shown `delay` hundredths of a second each.
pub(super) fn encode(
    (width, height): (u16, u16),
    palette: [[u8; 3]; 2],
    frames: &[u8],
    delay: u16,
) -> anyhow::Result<Vec<u8>> {
    let mut gif = b"GIF89a".to_vec();
    gif.extend(width.to_le_bytes());
    gif.extend(height.to_le_bytes());
    // A global colour table of 2 entries, colour resolution 1 bit.
    gif.extend([0x80, 0, 0]);
    gif.extend(palette.iter().flatten());
    // NETSCAPE2.0: loop forever.
    gif.extend(b"\x21\xFF\x0BNETSCAPE2.0\x03\x01\x00\x00\x00");
    let pixels = usize::from(width) * usize::from(height);
    for index in frames {
        gif.extend([0x21, 0xF9, 0x04, 0x00]);
        gif.extend(delay.to_le_bytes());
        gif.extend([0x00, 0x00]);
        gif.push(0x2C);
        gif.extend([0, 0, 0, 0]);
        gif.extend(width.to_le_bytes());
        gif.extend(height.to_le_bytes());
        gif.push(0);
        gif.push(MIN_CODE_SIZE);
        for block in lzw(u32::from(*index), pixels).chunks(255) {
            gif.push(u8::try_from(block.len()).context("a GIF sub-block over 255 bytes")?);
            gif.extend(block);
        }
        gif.push(0);
    }
    gif.push(0x3B);
    Ok(gif)
}

/// `count` pixels of `index`: `clear, index, index` repeated, then the end
/// code. After a clear the second code adds one entry; the next clear
/// comes before the table reaches 8 entries, so the width never grows.
fn lzw(index: u32, count: usize) -> Vec<u8> {
    let mut bits = Bits::default();
    for pair in 0..count.div_ceil(2) {
        bits.put(CLEAR, WIDTH);
        let codes = if pair * 2 + 1 < count { 2 } else { 1 };
        for _ in 0..codes {
            bits.put(index, WIDTH);
        }
    }
    bits.put(END, WIDTH);
    bits.finish()
}
