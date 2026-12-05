//! Sources in layouts the stock encoders do not write, built byte by byte:
//! lossless JPEG (SOF3), interlaced and palette PNG, CMYK, tiled and
//! Deflate-compressed TIFF, and a GIF frame larger than its screen.

use image::codecs::gif::GifEncoder;
use image::{Delay, Frame, RgbaImage};

use super::bomb_files::png_chunk;

/// A zlib stream of stored (uncompressed) DEFLATE blocks holding `data`.
pub(super) fn stored_zlib(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = if data.is_empty() {
        vec![&[]]
    } else {
        data.chunks(0xFFFF).collect()
    };
    let last = blocks.len() - 1;
    for (index, block) in blocks.into_iter().enumerate() {
        out.push(u8::from(index == last));
        let len = u16::try_from(block.len()).unwrap();
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

/// The Adam7 passes: start column, start row, column step, row step.
const ADAM7: [(u32, u32, u32, u32); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

/// An 8-bit PNG of colour type `color` (0 grey, 2 RGB, 3 palette, 4 grey
/// and alpha, 6 RGBA) from interleaved `pixels`, Adam7-interlaced or not.
/// A palette PNG takes `palette` (RGB triples) and one index per pixel.
pub(super) fn png(
    width: u32,
    height: u32,
    color: u8,
    interlaced: bool,
    palette: &[u8],
    pixels: &[u8],
) -> Vec<u8> {
    let channels = match color {
        0 | 3 => 1,
        4 => 2,
        2 => 3,
        _ => 4,
    };
    let at = |x: u32, y: u32| ((y * width + x) * channels) as usize;
    let mut raw = Vec::with_capacity(pixels.len() + height as usize * 8);
    let passes: &[(u32, u32, u32, u32)] = if interlaced { &ADAM7 } else { &[(0, 0, 1, 1)] };
    for &(left, top, dx, dy) in passes {
        if left >= width {
            continue;
        }
        for y in (top..height).step_by(dy as usize) {
            raw.push(0); // filter: none
            for x in (left..width).step_by(dx as usize) {
                raw.extend_from_slice(&pixels[at(x, y)..at(x, y) + channels as usize]);
            }
        }
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, color, 0, 0, u8::from(interlaced)]);
    png_chunk(&mut out, *b"IHDR", &ihdr);
    if color == 3 {
        png_chunk(&mut out, *b"PLTE", palette);
    }
    png_chunk(&mut out, *b"IDAT", &stored_zlib(&raw));
    png_chunk(&mut out, *b"IEND", &[]);
    out
}

/// How a TIFF cuts its pixels into chunks.
#[derive(Clone, Copy)]
pub(super) enum TiffChunks {
    /// Strips of this many rows.
    Strips(u32),
    /// Square tiles of this side (a multiple of 16).
    Tiles(u32),
}

/// A little-endian 8-bit TIFF of `channels` interleaved samples with
/// photometric interpretation `photometric` (1 grey, 2 RGB, 5 CMYK), cut
/// into `chunks`, each chunk Deflate-compressed when `deflate`.
pub(super) fn tiff(
    width: u32,
    height: u32,
    channels: u16,
    photometric: u16,
    chunks: TiffChunks,
    deflate: bool,
    pixels: &[u8],
) -> Vec<u8> {
    let row = width as usize * usize::from(channels);
    let mut parts: Vec<Vec<u8>> = Vec::new();
    match chunks {
        TiffChunks::Strips(rows) => {
            for strip in pixels.chunks(row * rows as usize) {
                parts.push(strip.to_vec());
            }
        }
        TiffChunks::Tiles(side) => {
            let pixel = usize::from(channels);
            for top in (0..height).step_by(side as usize) {
                for left in (0..width).step_by(side as usize) {
                    let mut tile = vec![0; side as usize * side as usize * pixel];
                    for y in top..(top + side).min(height) {
                        let from = y as usize * row + left as usize * pixel;
                        let len = (side.min(width - left) as usize) * pixel;
                        let to = (y - top) as usize * side as usize * pixel;
                        tile[to..to + len].copy_from_slice(&pixels[from..from + len]);
                    }
                    parts.push(tile);
                }
            }
        }
    }
    if deflate {
        parts = parts.iter().map(|part| stored_zlib(part)).collect();
    }
    let mut out = b"II*\0\0\0\0\0".to_vec();
    let mut offsets = Vec::new();
    for part in &parts {
        offsets.push(u32::try_from(out.len()).unwrap());
        out.extend_from_slice(part);
    }
    let counts: Vec<u32> = parts
        .iter()
        .map(|part| u32::try_from(part.len()).unwrap())
        .collect();
    let (short, long) = (3u16, 4u16);
    let mut entries: Vec<(u16, u16, Vec<u32>)> = vec![
        (256, long, vec![width]),
        (257, long, vec![height]),
        (258, short, vec![8; usize::from(channels)]),
        (259, short, vec![if deflate { 8 } else { 1 }]),
        (262, short, vec![u32::from(photometric)]),
        (277, short, vec![u32::from(channels)]),
        (284, short, vec![1]),
    ];
    match chunks {
        TiffChunks::Strips(rows) => {
            entries.push((273, long, offsets));
            entries.push((278, long, vec![rows]));
            entries.push((279, long, counts));
        }
        TiffChunks::Tiles(side) => {
            entries.push((322, long, vec![side]));
            entries.push((323, long, vec![side]));
            entries.push((324, long, offsets));
            entries.push((325, long, counts));
        }
    }
    entries.sort_by_key(|entry| entry.0);
    write_ifd(&mut out, &entries);
    out
}

/// Appends the one IFD of `entries` (sorted by tag), its out-of-line values
/// after it, and points the header at it.
fn write_ifd(out: &mut Vec<u8>, entries: &[(u16, u16, Vec<u32>)]) {
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let ifd = out.len();
    out[4..8].copy_from_slice(&u32::try_from(ifd).unwrap().to_le_bytes());
    let mut extra_at = ifd + 2 + entries.len() * 12 + 4;
    let mut extra = Vec::new();
    out.extend_from_slice(&u16::try_from(entries.len()).unwrap().to_le_bytes());
    for (tag, kind, values) in entries {
        let mut bytes = Vec::new();
        for &value in values {
            if *kind == 3 {
                bytes.extend_from_slice(&u16::try_from(value).unwrap().to_le_bytes());
            } else {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&u32::try_from(values.len()).unwrap().to_le_bytes());
        if bytes.len() <= 4 {
            bytes.resize(4, 0);
            out.extend_from_slice(&bytes);
        } else {
            out.extend_from_slice(&u32::try_from(extra_at).unwrap().to_le_bytes());
            extra_at += bytes.len();
            extra.extend_from_slice(&bytes);
        }
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&extra);
}

/// A lossless (SOF3) 8-bit JPEG of `width`×`height` with `components`
/// components, every sample 128: one DC Huffman code of one bit for a
/// difference of 0, so each sample costs one bit.
pub(super) fn lossless_jpeg(width: u16, height: u16, components: u8) -> Vec<u8> {
    let samples = usize::from(width) * usize::from(height) * usize::from(components);
    assert_eq!(samples % 8, 0, "whole bytes of entropy-coded data");
    let mut out = vec![0xFF, 0xD8];
    // SOF3: precision, height, width, components (id, 1×1 sampling, table 0).
    let mut sof = vec![8];
    sof.extend_from_slice(&height.to_be_bytes());
    sof.extend_from_slice(&width.to_be_bytes());
    sof.push(components);
    for id in 1..=components {
        sof.extend_from_slice(&[id, 0x11, 0]);
    }
    segment(&mut out, 0xC3, &sof);
    // DHT: DC table 0, one code of length 1 for category 0.
    let mut dht = vec![0x00, 1];
    dht.extend_from_slice(&[0; 15]);
    dht.push(0);
    segment(&mut out, 0xC4, &dht);
    // SOS: every component on table 0; predictor 1; no point transform.
    let mut sos = vec![components];
    for id in 1..=components {
        sos.extend_from_slice(&[id, 0x00]);
    }
    sos.extend_from_slice(&[1, 0, 0]);
    segment(&mut out, 0xDA, &sos);
    out.resize(out.len() + samples / 8, 0);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

fn segment(out: &mut Vec<u8>, marker: u8, body: &[u8]) {
    out.extend_from_slice(&[0xFF, marker]);
    out.extend_from_slice(&u16::try_from(body.len() + 2).unwrap().to_be_bytes());
    out.extend_from_slice(body);
}

/// A GIF with a `screen`×`screen` logical screen and one flat
/// `frame`×`frame` frame at the origin (larger than the screen when
/// `frame > screen`).
pub(super) fn gif_frame_over_screen(screen: u16, frame: u16) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut out);
        let pixels =
            RgbaImage::from_pixel(u32::from(frame), u32::from(frame), [9, 9, 9, 255].into());
        let delay = Delay::from_numer_denom_ms(10, 1);
        encoder
            .encode_frame(Frame::from_parts(pixels, 0, 0, delay))
            .unwrap();
    }
    out[6..8].copy_from_slice(&screen.to_le_bytes());
    out[8..10].copy_from_slice(&screen.to_le_bytes());
    out
}
