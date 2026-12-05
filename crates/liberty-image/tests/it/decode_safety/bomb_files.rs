//! The bomb corpus, generated here byte by byte (no downloaded or committed
//! blobs; the crate's tests build every fixture): small files whose headers
//! promise enormous decodes.

use image::codecs::gif::GifEncoder;
use image::{Delay, Frame, Rgba, RgbaImage};

use crate::fixtures::jpeg_with;

/// CRC-32 (IEEE), as PNG chunks need. O(n) bitwise; the corpus is small.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// LSB-first bit writer for a DEFLATE stream.
struct Bits {
    out: Vec<u8>,
    acc: u32,
    len: u32,
}

impl Bits {
    /// Appends the low `count` bits of `value`, least significant first.
    fn put(&mut self, value: u32, count: u32) {
        self.acc |= value << self.len;
        self.len += count;
        while self.len >= 8 {
            self.out.push(self.acc.to_le_bytes()[0]);
            self.acc >>= 8;
            self.len -= 8;
        }
    }

    /// Appends a Huffman code (most significant bit first).
    fn code(&mut self, code: u32, count: u32) {
        self.put(code.reverse_bits() >> (32 - count), count);
    }
}

/// A zlib stream inflating to `len` zero bytes, about 1000:1: one fixed-Huffman
/// block of a literal 0 then copies of length 258 at distance 1.
fn zlib_zeros(len: u32) -> Vec<u8> {
    let mut bits = Bits {
        out: vec![0x78, 0x01],
        acc: 0,
        len: 0,
    };
    bits.put(0b011, 3); // BFINAL, BTYPE = fixed Huffman
    bits.code(0b0011_0000, 8); // literal 0
    let mut left = len - 1;
    while left >= 258 {
        bits.code(0b1100_0101, 8); // length code 285: 258
        bits.code(0, 5); // distance code 0: 1
        left -= 258;
    }
    for _ in 0..left {
        bits.code(0b0011_0000, 8);
    }
    bits.code(0, 7); // end of block
    let pad = (8 - bits.len % 8) % 8;
    bits.put(0, pad); // to a byte boundary
    let mut out = bits.out;
    // Adler-32 of zeros: a = 1, b = len.
    out.extend_from_slice(&(((len % 65_521) << 16) | 1).to_be_bytes());
    out
}

pub(super) fn png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
    let start = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// A PNG whose header says `width`×`height` at `depth` bits and colour type
/// `color`, with an IDAT that inflates to 1 MiB of zeros.
pub(super) fn png_bomb(width: u32, height: u32, depth: u8, color: u8) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[depth, color, 0, 0, 0]);
    png_chunk(&mut out, *b"IHDR", &ihdr);
    png_chunk(&mut out, *b"IDAT", &zlib_zeros(1 << 20));
    png_chunk(&mut out, *b"IEND", &[]);
    out
}

/// A GIF with `frames` 1×1 frames and a `width`×`height` logical screen.
pub(super) fn gif_bomb(frames: usize, width: u16, height: u16) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut out);
        for i in 0..frames {
            let shade = u8::try_from(i % 2).unwrap() * 255;
            let pixel = RgbaImage::from_pixel(1, 1, Rgba([shade, 0, 0, 255]));
            let frame = Frame::from_parts(pixel, 0, 0, Delay::from_numer_denom_ms(10, 1));
            encoder.encode_frame(frame).unwrap();
        }
    }
    out[6..8].copy_from_slice(&width.to_le_bytes());
    out[8..10].copy_from_slice(&height.to_le_bytes());
    out
}

/// A GIF with a 1×1 screen and one frame descriptor of `width`×`height`
/// whose image data ends at once: 40 bytes that promise a frame buffer of
/// `width × height × 4` bytes.
pub(super) fn gif_frame_bomb(width: u16, height: u16) -> Vec<u8> {
    let mut out = b"GIF89a\x01\0\x01\0\0\0\0".to_vec();
    out.push(0x2C);
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    // A local table of two colours, LZW code size 2, one data sub-block.
    out.extend_from_slice(&[0x80, 0, 0, 0, 255, 255, 255, 2, 2, 0x44, 0x01, 0]);
    out.push(0x3B);
    out
}

/// A little-endian TIFF, 1 × `rows` 8-bit grey with one row per strip, whose
/// strip tables (`rows` entries each) point past the end of the file.
pub(super) fn tiff_strip_bomb(rows: u32) -> Vec<u8> {
    const LONG: u16 = 4;
    const SHORT: u16 = 3;
    let entries: [(u16, u16, u32, u32); 9] = [
        (256, LONG, 1, 1),          // ImageWidth
        (257, LONG, 1, rows),       // ImageLength
        (258, SHORT, 1, 8),         // BitsPerSample
        (259, SHORT, 1, 1),         // Compression: none
        (262, SHORT, 1, 1),         // PhotometricInterpretation: BlackIsZero
        (273, LONG, rows, 1 << 30), // StripOffsets
        (277, SHORT, 1, 1),         // SamplesPerPixel
        (278, LONG, 1, 1),          // RowsPerStrip
        (279, LONG, rows, 1 << 30), // StripByteCounts
    ];
    let mut out = b"II*\0\x08\0\0\0".to_vec();
    out.extend_from_slice(&u16::try_from(entries.len()).unwrap().to_le_bytes());
    for (tag, kind, count, value) in entries {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

/// A real 8×8 baseline JPEG whose frame header is patched to `width`×`height`.
pub(super) fn jpeg_bomb(width: u16, height: u16) -> Vec<u8> {
    let mut jpeg = jpeg_with(&image::RgbImage::new(8, 8), None, None);
    let sof = jpeg
        .windows(2)
        .position(|marker| marker == [0xFF, 0xC0])
        .expect("a baseline frame header");
    // FFC0, length (2), precision (1), height (2), width (2).
    jpeg[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
    jpeg[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
    jpeg
}

/// `real` (a JPEG) with a decoy frame header hidden where a walk that reads
/// `FF 00` as a marker would land (security review C3): after the start
/// marker, `FF 00 00 0C` (to `jpeg-decoder`, a stuffed byte and stray
/// bytes; read as a marker, a 12-byte segment), then a comment holding a
/// progressive frame header with no components at that offset.
pub(super) fn jpeg_decoy_frame_after_stuffing(real: &[u8]) -> Vec<u8> {
    let decoy = [0xFF, 0xC2, 0, 8, 8, 0, 16, 0, 16, 0];
    let mut out = vec![0xFF, 0xD8, 0xFF, 0x00, 0x00, 0x0C];
    // The comment: marker, length 18, six filler bytes, the decoy.
    out.extend_from_slice(&[0xFF, 0xFE, 0, 18, 1, 2, 3, 4, 5, 6]);
    out.extend_from_slice(&decoy);
    out.extend_from_slice(real.strip_prefix(&[0xFF, 0xD8]).expect("a JPEG"));
    out
}
