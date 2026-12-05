//! Verifies that AVIF encoding stays strictly single-threaded inside its
//! compute permit (Task D6): no extra rayon/rav1e worker threads and single-tile
//! output matching `ravif::Encoder::with_num_threads(Some(1))`.

use image::{DynamicImage, Rgb, RgbImage, Rgba, RgbaImage};
use liberty_image::encode::{OutputFormat, SourceFormat};
use liberty_image::exec::{AssetMeta, encode, encode_avif};
use rgb::FromSlice;

fn textured_rgb(width: u32, height: u32) -> DynamicImage {
    let image = RgbImage::from_fn(width, height, |x, y| {
        let noise = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503)) % 48;
        let ch =
            |base: u32| u8::try_from((base + noise).min(255)).expect("clamped channel fits in u8");
        Rgb([
            ch(x * 200 / width),
            ch(y * 200 / height),
            ch((x + y) * 100 / (width + height)),
        ])
    });
    DynamicImage::ImageRgb8(image)
}

fn textured_rgba(width: u32, height: u32) -> DynamicImage {
    let image = RgbaImage::from_fn(width, height, |x, y| {
        let noise = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503)) % 48;
        let ch =
            |base: u32| u8::try_from((base + noise).min(255)).expect("clamped channel fits in u8");
        Rgba([
            ch(x * 200 / width),
            ch(y * 200 / height),
            ch((x + y) * 100 / (width + height)),
            u8::try_from((x + y) % 256).expect("modulo 256 fits in u8"),
        ])
    });
    DynamicImage::ImageRgba8(image)
}

#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "integration test reads /proc/self/task to count OS threads"
)]
fn thread_count() -> usize {
    std::fs::read_dir("/proc/self/task")
        .expect("read /proc/self/task")
        .count()
}

#[test]
fn avif_encode_uses_one_thread() {
    // 512×384 exceeds ravif's min_tile_size² (256²) by 3×, so default multi-threaded
    // encoding splits tiles and diverges from `with_num_threads(Some(1))`.
    let rgb = textured_rgb(512, 384);
    let rgba = textured_rgba(512, 384);

    #[cfg(target_os = "linux")]
    let threads_before = thread_count();

    let rgb_bytes = encode_avif(&rgb, 60, 8).expect("encode RGB AVIF");
    let rgba_bytes = encode_avif(&rgba, 60, 8).expect("encode RGBA AVIF");

    #[cfg(target_os = "linux")]
    {
        let threads_after = thread_count();
        assert!(
            threads_after <= threads_before,
            "AVIF encode spawned worker threads: before={threads_before}, after={threads_after}"
        );
    }

    let rgb_meta = AssetMeta::probe(&rgb_bytes).expect("probe encoded RGB AVIF");
    assert_eq!(rgb_meta.format, SourceFormat::Avif);
    assert_eq!((rgb_meta.width, rgb_meta.height), (512, 384));

    let rgba_meta = AssetMeta::probe(&rgba_bytes).expect("probe encoded RGBA AVIF");
    assert_eq!(rgba_meta.format, SourceFormat::Avif);
    assert_eq!((rgba_meta.width, rgba_meta.height), (512, 384));

    let expected_rgb = ravif::Encoder::new()
        .with_quality(60.0)
        .with_speed(8)
        .with_num_threads(Some(1))
        .encode_rgb(ravif::Img::new(rgb.to_rgb8().as_raw().as_rgb(), 512, 384))
        .expect("reference single-thread RGB AVIF")
        .avif_file;
    assert_eq!(
        rgb_bytes, expected_rgb,
        "RGB AVIF output diverged from single-threaded ravif encoder"
    );

    let expected_rgba = ravif::Encoder::new()
        .with_quality(60.0)
        .with_speed(8)
        .with_num_threads(Some(1))
        .encode_rgba(ravif::Img::new(
            rgba.to_rgba8().as_raw().as_rgba(),
            512,
            384,
        ))
        .expect("reference single-thread RGBA AVIF")
        .avif_file;
    assert_eq!(
        rgba_bytes, expected_rgba,
        "RGBA AVIF output diverged from single-threaded ravif encoder"
    );
}

/// Every platform: an encode never starts rayon's global pool (one thread
/// per CPU, outside the compute permits). `rav1e`'s scene detection links
/// rayon even without `threading`; were an encode to run any work there,
/// the global pool would exist afterwards and could no longer be built.
/// nextest runs each test in its own process, so nothing else built it.
#[test]
fn avif_encode_never_starts_the_global_rayon_pool() {
    for image in [textured_rgb(512, 384), textured_rgba(512, 384)] {
        encode_avif(&image, 60, 8).expect("encode AVIF");
    }
    let built = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build_global();
    assert!(
        built.is_ok(),
        "an AVIF encode ran on rayon's global pool: {built:?}"
    );
}

#[test]
fn avif_encode_handles_small_images_and_quality_bounds() {
    let small_rgb = textured_rgb(16, 16);
    let small_rgba = textured_rgba(16, 16);

    for quality in [1_u8, 100_u8] {
        let rgb = encode_avif(&small_rgb, quality, 10).expect("small RGB AVIF");
        let meta = AssetMeta::probe(&rgb).expect("probe small RGB AVIF");
        assert_eq!(meta.format, SourceFormat::Avif);
        assert_eq!((meta.width, meta.height), (16, 16));

        let rgba = encode_avif(&small_rgba, quality, 10).expect("small RGBA AVIF");
        let meta = AssetMeta::probe(&rgba).expect("probe small RGBA AVIF");
        assert_eq!(meta.format, SourceFormat::Avif);
        assert_eq!((meta.width, meta.height), (16, 16));
    }

    for invalid in [0, 101] {
        assert!(encode_avif(&small_rgb, invalid, 8).is_err());
        assert!(encode(&small_rgb, OutputFormat::Avif, Some(invalid), None).is_err());
    }
    assert!(encode_avif(&small_rgb, 60, 0).is_err());
    assert!(encode_avif(&small_rgb, 60, 11).is_err());
}
