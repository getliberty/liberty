//! A WebP lossless (VP8L) encoder for one flat ARGB colour: no transforms,
//! no colour cache, and five simple prefix codes of one symbol each, which
//! a decoder reads in zero bits per pixel. O(1) in the pixel count.

use anyhow::Context as _;

use super::bits::Bits;

/// The VP8L signature byte.
const SIGNATURE: u32 = 0x2F;

/// The WebP of a `width`×`height` image (each 1 to 16384) of the colour
/// `[alpha, red, green, blue]`.
pub(super) fn encode(
    width: u16,
    height: u16,
    [alpha, red, green, blue]: [u8; 4],
) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(
        (1..=16_384).contains(&width) && (1..=16_384).contains(&height),
        "a WebP side is 1 to 16384 pixels"
    );
    let mut bits = Bits::default();
    bits.put(SIGNATURE, 8);
    bits.put(u32::from(width) - 1, 14);
    bits.put(u32::from(height) - 1, 14);
    bits.put(u32::from(alpha != u8::MAX), 1);
    bits.put(0, 3); // version
    bits.put(0, 1); // no transform
    bits.put(0, 1); // no colour cache
    bits.put(0, 1); // no meta prefix codes
    // Green, red, blue, alpha, distance: each a simple code of one 8-bit symbol.
    for symbol in [green, red, blue, alpha, 0] {
        bits.put(1, 1); // simple code
        bits.put(0, 1); // one symbol
        bits.put(1, 1); // 8-bit symbol
        bits.put(u32::from(symbol), 8);
    }
    let mut data = bits.finish();
    let length = u32::try_from(data.len()).context("a VP8L stream over 4 GiB")?;
    if data.len() % 2 == 1 {
        data.push(0);
    }
    let riff = u32::try_from(4 + 8 + data.len()).context("a WebP over 4 GiB")?;
    let mut webp = b"RIFF".to_vec();
    webp.extend(riff.to_le_bytes());
    webp.extend(b"WEBPVP8L");
    webp.extend(length.to_le_bytes());
    webp.extend(data);
    Ok(webp)
}
