//! Decode peak heap of the layouts whose decoders hold more than the plain
//! rows of `peak.rs`: lossless JPEG, lossy WebP with alpha, animated WebP,
//! CMYK, tiled and compressed TIFF, interlaced and palette PNG, and a GIF
//! frame larger than its screen. Each stays within its estimate (and the
//! estimate within twice the peak plus 2 MiB).

use image::{DynamicImage, RgbaImage};
use liberty_core::Limits;
use liberty_image::encode::SourceFormat;
use liberty_image::exec::{ExecError, decode};

use super::layouts::{TiffChunks, gif_frame_over_screen, lossless_jpeg, png, tiff};
use super::meter::peak_heap_during;
use super::peak::{HEIGHT, WIDTH, assert_estimate_at, noisy};

/// The test photo with a varying alpha channel (an all-opaque one is
/// encoded without alpha).
fn translucent() -> RgbaImage {
    let mut rgba = DynamicImage::ImageRgb8(noisy(WIDTH, HEIGHT)).to_rgba8();
    for (index, pixel) in rgba.pixels_mut().enumerate() {
        pixel.0[3] = u8::try_from(index % 251).unwrap();
    }
    rgba
}

#[test]
fn lossless_jpeg_decodes_at_full_size_within_the_estimate() {
    // 2000² grey asked for at 1/8: the decoder ignores the scale and holds
    // full-size planes, which the estimate counts.
    let grey = lossless_jpeg(2000, 2000, 1);
    assert_estimate_at("jpeg lossless grey 2000²", &grey, 8, 1);
    assert_estimate_at("jpeg lossless rgb", &lossless_jpeg(1024, 768, 3), 1, 1);
    let max_pixels = Limits::DEFAULT.image.max_input_pixels;
    let decoded = decode(&grey, SourceFormat::Jpeg, 8, max_pixels).unwrap();
    assert_eq!(decoded.shrink, 1);
    assert_eq!(
        (decoded.image.width(), decoded.image.height()),
        (2000, 2000)
    );
}

#[test]
fn lossless_jpeg_over_budget_is_refused_before_decoding() {
    // 2000² RGB within a 4 Mpx limit: 4 M × 3 × 10 B of scan buffers is
    // 120 MB against a budget of about 17 MB, at every shrink.
    let bytes = lossless_jpeg(2000, 2000, 3);
    let (decoded, peak) = peak_heap_during(|| decode(&bytes, SourceFormat::Jpeg, 8, 4_000_000));
    assert!(peak <= 1 << 20, "held {peak} bytes before refusing");
    assert!(
        matches!(decoded, Err(ExecError::MemoryLimit { needed, .. }) if needed > 120_000_000),
        "{decoded:?}"
    );
}

#[test]
fn webp_alpha_and_animation_peaks_stay_within_the_estimate() {
    let rgba = translucent();
    let lossy_alpha = webp::Encoder::from_rgba(rgba.as_raw(), WIDTH, HEIGHT)
        .encode(80.0)
        .to_vec();
    assert_estimate_at("webp lossy alpha", &lossy_alpha, 1, 1);
    let shifted: Vec<u8> = rgba.as_raw().iter().map(|v| v.wrapping_add(40)).collect();
    for (name, lossless) in [("webp animated lossy", 0), ("webp animated lossless", 1)] {
        let mut config = webp::WebPConfig::new().unwrap();
        config.lossless = lossless;
        config.quality = 80.0;
        let mut encoder = webp::AnimEncoder::new(WIDTH, HEIGHT, &config);
        encoder.add_frame(webp::AnimFrame::from_rgba(rgba.as_raw(), WIDTH, HEIGHT, 0));
        encoder.add_frame(webp::AnimFrame::from_rgba(&shifted, WIDTH, HEIGHT, 100));
        assert_estimate_at(name, &encoder.encode(), 1, 1);
    }
}

#[test]
fn tiff_layout_peaks_stay_within_the_estimate() {
    let photo = noisy(WIDTH, HEIGHT);
    let rgb = photo.as_raw();
    let cmyk: Vec<u8> = photo
        .pixels()
        .flat_map(|p| [p.0[0], p.0[1], p.0[2], p.0[0] / 3])
        .collect();
    let (strips, tiles) = (TiffChunks::Strips(8), TiffChunks::Tiles(256));
    for (name, bytes) in [
        ("tiff cmyk", tiff(WIDTH, HEIGHT, 4, 5, strips, false, &cmyk)),
        ("tiff tiled", tiff(WIDTH, HEIGHT, 3, 2, tiles, false, rgb)),
        ("tiff deflate", tiff(WIDTH, HEIGHT, 3, 2, strips, true, rgb)),
        (
            "tiff deflate, one strip",
            tiff(WIDTH, HEIGHT, 3, 2, TiffChunks::Strips(HEIGHT), true, rgb),
        ),
        (
            "tiff tiled deflate",
            tiff(WIDTH, HEIGHT, 3, 2, tiles, true, rgb),
        ),
    ] {
        assert_estimate_at(name, &bytes, 1, 1);
    }
}

#[test]
fn png_layout_peaks_stay_within_the_estimate() {
    let photo = noisy(WIDTH, HEIGHT);
    let rgba = translucent();
    let indices: Vec<u8> = photo.pixels().map(|p| p.0[0]).collect();
    let palette: Vec<u8> = (0..=255u8).flat_map(|v| [v, 255 - v, v / 2]).collect();
    for (name, bytes) in [
        (
            "png interlaced rgb",
            png(WIDTH, HEIGHT, 2, true, &[], photo.as_raw()),
        ),
        (
            "png interlaced rgba",
            png(WIDTH, HEIGHT, 6, true, &[], rgba.as_raw()),
        ),
        (
            "png palette",
            png(WIDTH, HEIGHT, 3, false, &palette, &indices),
        ),
        (
            "png palette interlaced",
            png(WIDTH, HEIGHT, 3, true, &palette, &indices),
        ),
    ] {
        assert_estimate_at(name, &bytes, 1, 1);
    }
}

#[test]
fn gif_frame_larger_than_its_screen_stays_within_the_estimate() {
    // A 1×1 screen with one 2000² frame: a few KB that `image` decodes into
    // a 2000² frame buffer before clipping it to the screen.
    let bytes = gif_frame_over_screen(1, 2000);
    assert!(bytes.len() < 16 << 10, "the file is {} bytes", bytes.len());
    assert_estimate_at("gif frame over screen", &bytes, 1, 1);
}
