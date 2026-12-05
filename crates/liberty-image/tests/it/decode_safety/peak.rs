//! Decode peak heap: every decode stays within the peak estimate `prepare`
//! admitted it with (the decode peak table), and a decode whose estimate is
//! over the budget is refused before the decoder allocates.
//!
//! Each decode is measured once: the meter (`meter.rs`, `dhat`) records the
//! exact high-water mark, so no run can miss a peak.

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use jpeg_encoder::{ColorType, SamplingFactor};
use liberty_image::encode::SourceFormat;
use liberty_image::exec::{Action, AssetMeta, ExecError, ExecOptions, decode, prepare};
use liberty_image::params::TransformParams;

use super::meter::peak_heap_during;
use crate::fixtures::encoded;

/// What refusing a decode may cost: header parsing and decoder tables only.
const REFUSAL_HEAP: usize = 1 << 20;

/// The test photo size: 0.8 Mpx, large next to the 1 MiB fixed overhead.
pub(super) const WIDTH: u32 = 1024;
pub(super) const HEIGHT: u32 = 768;

/// A JPEG of `width`×`height` in `color`, every sample `level` (flat
/// pixels compress to almost nothing) or, with `noisy`, the test photo.
struct JpegSpec {
    color: ColorType,
    sampling: SamplingFactor,
    progressive: bool,
}

impl JpegSpec {
    fn encode(&self, pixels: &[u8], width: u32, height: u32) -> Vec<u8> {
        let side = |n: u32| u16::try_from(n).unwrap();
        let mut out = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut out, 90);
        encoder.set_sampling_factor(self.sampling);
        encoder.set_progressive(self.progressive);
        encoder
            .encode(pixels, side(width), side(height), self.color)
            .unwrap();
        out
    }

    fn channels(&self) -> usize {
        match self.color {
            ColorType::Luma => 1,
            ColorType::Cmyk => 4,
            _ => 3,
        }
    }

    /// The coefficient rows that may wait for `jpeg-decoder`'s worker
    /// threads at `1 / shrink`: every block, 128 B each, when the output
    /// is wider than 128 px.
    fn queued_bytes(&self, shrink: u32) -> u64 {
        if WIDTH.div_ceil(shrink) <= 128 {
            return 0;
        }
        let blocks_444 = u64::from(WIDTH / 8) * u64::from(HEIGHT / 8);
        let blocks = match (self.channels(), self.sampling) {
            (3, SamplingFactor::R_4_2_0) => blocks_444 / 4 * 6,
            (channels, _) => blocks_444 * u64::try_from(channels).unwrap(),
        };
        blocks * 128
    }

    /// The test photo in this spec's colour type.
    fn photo(&self) -> Vec<u8> {
        let photo = noisy(WIDTH, HEIGHT);
        let pixels: Vec<u8> = match self.channels() {
            1 => photo.pixels().map(|p| p.0[1]).collect(),
            4 => photo
                .pixels()
                .flat_map(|p| [p.0[0], p.0[1], p.0[2], p.0[0] / 3])
                .collect(),
            _ => photo.into_raw(),
        };
        self.encode(&pixels, WIDTH, HEIGHT)
    }
}

/// Deterministic, poorly compressible pixels.
pub(super) fn noisy(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, y| {
        let v = u8::try_from((x * 37 + y * 91 + x * y) % 256).unwrap();
        Rgb([v, 255 - v, v / 2])
    })
}

#[test]
fn progressive_cmyk_jpeg_over_budget_is_refused_before_decoding() {
    // 2000×2000 CMYK: within a 4 Mpx pixel limit, but progressive decoding
    // holds 4 × 4 M × 2 bytes of coefficients whatever the shrink: 32 MB
    // against a budget of about 17 MB (4 bytes per allowed pixel and the
    // decoder tables).
    let spec = JpegSpec {
        color: ColorType::Cmyk,
        sampling: SamplingFactor::R_4_4_4,
        progressive: true,
    };
    let bomb = spec.encode(&vec![90; 2000 * 2000 * 4], 2000, 2000);
    assert!(bomb.len() < 512 << 10, "the bomb is {} bytes", bomb.len());
    for shrink in [1, 8] {
        let (decoded, peak) =
            peak_heap_during(|| decode(&bomb, SourceFormat::Jpeg, shrink, 4_000_000));
        assert!(peak <= REFUSAL_HEAP, "held {peak} bytes before refusing");
        let error = decoded.expect_err("decode refuses the bomb");
        assert!(
            matches!(error, ExecError::MemoryLimit { needed, limit }
                if needed > 32_000_000 && limit < 20_000_000),
            "{error:?}"
        );
    }
}

/// A decode as a render would run it: a resize to `1 / shrink` of `bytes`
/// is prepared (which admits the decode), then decoded and measured against
/// the decode's estimate.
#[derive(Clone, Copy)]
struct Measured {
    shrink: u32,
    estimate: u64,
    peak: u64,
}

fn measure(bytes: &[u8], shrink: u32) -> Measured {
    let meta = AssetMeta::probe(bytes).unwrap();
    let options = ExecOptions::default();
    // `q` keeps a full-size request from being served as the original, and
    // `frame` an animation (its first frame is rendered).
    let params =
        TransformParams::parse(&format!("w={}&q=80&frame=1", meta.width / shrink)).unwrap();
    let prepared = prepare(&params, &meta, None, &options).unwrap();
    let Action::Render { shrink, .. } = prepared.action else {
        panic!("a resize renders: {:?}", prepared.action);
    };
    let cost = meta.admit_decode(shrink, options.max_input_pixels).unwrap();
    assert_eq!(
        cost.shrink, shrink,
        "the render was admitted with this decode"
    );
    let (_, peak) =
        peak_heap_during(|| decode(bytes, meta.format, shrink, options.max_input_pixels).unwrap());
    Measured {
        shrink,
        estimate: cost.peak_bytes,
        peak: u64::try_from(peak).unwrap(),
    }
}

/// The estimate holds the measured peak heap, and is at most twice it plus
/// 2 MiB, so the server's decode memory is not wasted on over-reservation.
fn assert_estimate(name: &str, bytes: &[u8], shrinks: &[u32]) {
    for &want in shrinks {
        assert_estimate_at(name, bytes, want, want);
    }
}

/// [`assert_estimate`] for a resize to `1 / request` that the decoder
/// performs at `1 / shrink`.
pub(super) fn assert_estimate_at(name: &str, bytes: &[u8], request: u32, shrink: u32) {
    assert_measured(name, &measure(bytes, request), shrink, 0);
}

/// The estimate holds the peak, and without `scheduled` (a term whose
/// filling depends on thread scheduling, an analytic worst case) it is
/// at most twice the peak plus 2 MiB.
fn assert_measured(name: &str, measured: &Measured, shrink: u32, scheduled: u64) {
    let Measured {
        shrink: decoded_at,
        estimate,
        peak,
    } = *measured;
    assert_eq!(
        decoded_at, shrink,
        "{name}: decoded at an unexpected shrink"
    );
    assert!(
        peak <= estimate,
        "{name} at 1/{shrink}: peak heap {peak} > estimate {estimate}"
    );
    assert!(
        estimate - scheduled <= 2 * peak + (2 << 20),
        "{name} at 1/{shrink}: estimate {estimate} less {scheduled} scheduled > 2 × peak {peak} + 2 MiB"
    );
}

#[test]
fn jpeg_decode_peaks_stay_within_the_estimate() {
    let (yuv420, yuv444) = (SamplingFactor::R_4_2_0, SamplingFactor::R_4_4_4);
    for (name, color, sampling, progressive) in [
        ("jpeg 4:2:0", ColorType::Rgb, yuv420, false),
        ("jpeg 4:4:4", ColorType::Rgb, yuv444, false),
        ("jpeg grey", ColorType::Luma, yuv444, false),
        ("jpeg cmyk", ColorType::Cmyk, yuv444, false),
        ("jpeg progressive 4:2:0", ColorType::Rgb, yuv420, true),
        ("jpeg progressive 4:4:4", ColorType::Rgb, yuv444, true),
        ("jpeg progressive cmyk", ColorType::Cmyk, yuv444, true),
    ] {
        let spec = JpegSpec {
            color,
            sampling,
            progressive,
        };
        // Flat pixels are cheap to entropy-decode, so the coefficient rows
        // queue for the decoder's worker threads (the scheduled term).
        let samples = WIDTH as usize * HEIGHT as usize * spec.channels();
        let flat = spec.encode(&vec![90; samples], WIDTH, HEIGHT);
        for (kind, bytes) in [("photo", spec.photo()), ("flat", flat)] {
            for shrink in [1, 2, 4, 8] {
                let measured = measure(&bytes, shrink);
                let name = format!("{name} {kind}");
                assert_measured(&name, &measured, shrink, spec.queued_bytes(shrink));
            }
        }
    }
}

#[test]
fn other_decode_peaks_stay_within_the_estimate() {
    let photo = DynamicImage::ImageRgb8(noisy(WIDTH, HEIGHT));
    let rgba = DynamicImage::ImageRgba8(photo.to_rgba8());
    let rgb = photo.to_rgb8();
    let lossy = webp::Encoder::from_rgb(rgb.as_raw(), WIDTH, HEIGHT)
        .encode(80.0)
        .to_vec();
    let png = |image: DynamicImage| encoded(&image, ImageFormat::Png);
    for (name, bytes) in [
        ("png rgb", png(photo.clone())),
        ("png rgba", png(rgba.clone())),
        ("png grey", png(DynamicImage::ImageLuma8(photo.to_luma8()))),
        (
            "png grey+alpha",
            png(DynamicImage::ImageLumaA8(photo.to_luma_alpha8())),
        ),
        (
            "png 16-bit",
            png(DynamicImage::ImageRgb16(photo.to_rgb16())),
        ),
        (
            "png 16-bit rgba",
            png(DynamicImage::ImageRgba16(photo.to_rgba16())),
        ),
        ("gif", encoded(&rgba, ImageFormat::Gif)),
        ("webp lossless", encoded(&photo, ImageFormat::WebP)),
        ("webp lossy", lossy),
        ("tiff", encoded(&photo, ImageFormat::Tiff)),
    ] {
        assert_estimate(name, &bytes, &[1]);
    }
}
