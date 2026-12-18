//! A baseline JPEG encoder for one flat image: grayscale 128, so every
//! block's DC difference and every AC coefficient is zero, and each 8×8
//! block is two one-bit Huffman codes (DC category 0, end of block). An
//! APP1 Exif segment carries the `Orientation` tag. O(blocks).

use anyhow::Context as _;

/// The JPEG of a `width`×`height` mid-gray image whose Exif orientation is
/// `orientation` (1 to 8; 6 = rotate 90° clockwise to display).
pub(super) fn encode(width: u16, height: u16, orientation: u16) -> anyhow::Result<Vec<u8>> {
    let mut jpeg = vec![0xFF, 0xD8];
    segment(&mut jpeg, 0xE1, &exif(orientation))?;
    // Quantization table 0: all ones (the coefficients are zero anyway).
    segment(&mut jpeg, 0xDB, &[[0u8].as_slice(), &[1; 64]].concat())?;
    let mut frame = vec![8];
    frame.extend(height.to_be_bytes());
    frame.extend(width.to_be_bytes());
    // One component: id 1, no subsampling, quantization table 0.
    frame.extend([1, 1, 0x11, 0]);
    segment(&mut jpeg, 0xC0, &frame)?;
    // DC table 0 and AC table 0: one code of length 1 for symbol 0 (DC
    // category 0; AC end of block).
    for class in [0x00, 0x10] {
        let mut table = vec![class, 1];
        table.extend([0; 15]);
        table.push(0);
        segment(&mut jpeg, 0xC4, &table)?;
    }
    segment(&mut jpeg, 0xDA, &[1, 1, 0x00, 0, 63, 0])?;
    let blocks = usize::from(width.div_ceil(8)) * usize::from(height.div_ceil(8));
    // Two zero bits per block, padded with one bits to the byte.
    let bits = blocks * 2;
    jpeg.extend(std::iter::repeat_n(0, bits / 8));
    if bits % 8 != 0 {
        jpeg.push(0xFF >> (bits % 8));
    }
    jpeg.extend([0xFF, 0xD9]);
    Ok(jpeg)
}

/// A marker segment: `FF marker`, its length (itself included), `data`.
fn segment(jpeg: &mut Vec<u8>, marker: u8, data: &[u8]) -> anyhow::Result<()> {
    let length = u16::try_from(data.len() + 2).context("a JPEG segment over 64 KiB")?;
    jpeg.extend([0xFF, marker]);
    jpeg.extend(length.to_be_bytes());
    jpeg.extend(data);
    Ok(())
}

/// `Exif\0\0` and a big-endian TIFF with one IFD entry: Orientation (0x0112,
/// SHORT, count 1).
fn exif(orientation: u16) -> Vec<u8> {
    let mut exif = b"Exif\0\0MM\0\x2A\0\0\0\x08".to_vec();
    exif.extend(1u16.to_be_bytes());
    exif.extend([0x01, 0x12, 0x00, 0x03, 0, 0, 0, 1]);
    exif.extend(orientation.to_be_bytes());
    exif.extend([0, 0]);
    exif.extend(0u32.to_be_bytes());
    exif
}
