//! [`frame_count`]: how many frames a GIF, WebP or PNG holds, found by
//! walking container blocks without decompressing anything.

use crate::encode::SourceFormat;
use crate::exec::pixels::{Coding, gif_frames, webp_chunks, webp_coding};

/// Frames in `bytes` of `format`, counting no further than `cap + 1` (so a
/// count over `cap` means "more than `cap`"). Formats without animation,
/// and files whose blocks end early, count what was found; a still image
/// is 1.
///
/// The count is a lower bound: a walk stops at the first block it does not
/// recognise, and an APNG's `acTL` count is trusted. That is safe while
/// only the first frame is ever decoded; animated output must count the
/// frames it actually decodes, not this.
///
/// O(container blocks) time, stopping past `cap` (a GIF's blocks are all
/// walked: the decode estimate needs its largest frame); O(1) memory.
pub(super) fn frame_count(format: SourceFormat, bytes: &[u8], cap: u32) -> u32 {
    let stop = cap.saturating_add(1);
    match format {
        SourceFormat::Gif => gif_frames(bytes).count.min(stop),
        SourceFormat::Webp => webp_frames(bytes, stop),
        SourceFormat::Png => apng_frames(bytes).min(stop),
        _ => 1,
    }
    .max(1)
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// Counts the `ANMF` chunks of an animated WebP, up to `stop`; any other
/// WebP is one frame.
fn webp_frames(bytes: &[u8], stop: u32) -> u32 {
    if webp_coding(bytes) != Coding::WebpAnimated {
        return 1;
    }
    let mut frames = 0u32;
    for _ in webp_chunks(bytes).filter(|kind| kind == b"ANMF") {
        frames += 1;
        if frames >= stop {
            break;
        }
    }
    frames
}

/// The `acTL` frame count of an APNG (1 for plain PNG).
fn apng_frames(bytes: &[u8]) -> u32 {
    let mut at = 8usize;
    while let (Some(len), Some(kind)) = (be32(bytes, at), bytes.get(at + 4..at + 8)) {
        match kind {
            b"acTL" => match be32(bytes, at + 8) {
                Some(frames) => return frames,
                // Cut off inside `acTL`: no count to trust; the decoder
                // will fail on the missing image data.
                None => break,
            },
            b"IDAT" => break,
            _ => {
                let Some(next) = usize::try_from(len)
                    .ok()
                    .and_then(|len| at.checked_add(12)?.checked_add(len))
                else {
                    break;
                };
                at = next;
            }
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gif(frames: usize) -> Vec<u8> {
        use image::codecs::gif::GifEncoder;
        use image::{Delay, Frame, Rgba, RgbaImage};
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut out);
            for i in 0..frames {
                let shade = u8::try_from(i * 60).unwrap();
                let image = RgbaImage::from_pixel(4, 4, Rgba([shade, 0, 0, 255]));
                let frame = Frame::from_parts(image, 0, 0, Delay::from_numer_denom_ms(100, 1));
                encoder.encode_frame(frame).unwrap();
            }
        }
        out
    }

    #[test]
    fn counts_gif_frames_up_to_one_past_the_cap() {
        assert_eq!(frame_count(SourceFormat::Gif, &gif(1), 10), 1);
        assert_eq!(frame_count(SourceFormat::Gif, &gif(3), 10), 3);
        assert_eq!(frame_count(SourceFormat::Gif, &gif(4), 2), 3);
        assert_eq!(frame_count(SourceFormat::Gif, b"GIF89a", 10), 1);
    }

    #[test]
    fn counts_webp_animation_frames() {
        let mut webp = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x02\0\0\0\0\0\0\0\0\0".to_vec();
        for _ in 0..3 {
            webp.extend_from_slice(b"ANMF\x01\0\0\0x\0");
        }
        assert_eq!(frame_count(SourceFormat::Webp, &webp, 10), 3);
        assert_eq!(frame_count(SourceFormat::Webp, &webp, 1), 2);
        webp[20] = 0x10;
        assert_eq!(frame_count(SourceFormat::Webp, &webp, 10), 1);
    }

    #[test]
    fn reads_the_apng_frame_count() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(b"\0\0\0\x08acTL\0\0\0\x02\0\0\0\0crc!");
        assert_eq!(frame_count(SourceFormat::Png, &png, 10), 2);
        let mut huge = b"\x89PNG\r\n\x1a\n".to_vec();
        huge.extend_from_slice(b"\0\0\0\x08acTL\xff\xff\xff\xff\0\0\0\0crc!");
        assert_eq!(frame_count(SourceFormat::Png, &huge, 1000), 1001);
        assert_eq!(frame_count(SourceFormat::Png, b"\x89PNG\r\n\x1a\n", 10), 1);
    }
}
