//! Render peak heap: a whole `execute` (decode, resize, orientation,
//! effects, composition and encode) stays within the `peak_bytes` it was
//! prepared with, which is the weight the server holds for it, and leaves
//! no buffers behind. Each render is measured once with the exact meter
//! (`meter.rs`).

use bytes::Bytes;
use image::{DynamicImage, ImageFormat};
use jpeg_encoder::{ColorType, SamplingFactor};
use liberty_image::exec::{Action, AssetMeta, ExecError, ExecOptions, Prepared, execute, prepare};
use liberty_image::params::TransformParams;

use super::meter::{heap_left_by, peak_heap_during};
use super::peak::noisy;
use crate::fixtures::encoded;

/// `query` on `source`, prepared under `options`.
fn try_prepare(source: &Bytes, query: &str, options: &ExecOptions) -> Result<Prepared, ExecError> {
    let meta = AssetMeta::probe(source).unwrap();
    let params = TransformParams::parse(query).unwrap();
    prepare(&params, &meta, None, options)
}

/// `query` on `source`, prepared with the default options.
fn prepared(source: &Bytes, query: &str) -> Prepared {
    try_prepare(source, query, &ExecOptions::default()).unwrap()
}

/// How closely the estimate must follow the measured peak.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// At most twice the peak plus 2 MiB.
    Tight,
    /// Held only: the encoder allocates outside the Rust heap the meter
    /// counts (libwebp uses the C allocator), so the meter sees less than
    /// the estimate covers.
    HoldsOnly,
}

/// Executes `query` on `source` and checks its peak heap against the
/// prepared `peak_bytes`.
fn assert_render(name: &str, source: &Bytes, query: &str, fit: Fit) {
    let prepared = prepared(source, query);
    let Action::Render { peak_bytes, .. } = prepared.action else {
        panic!("{name}: {query} renders: {:?}", prepared.action);
    };
    let (output, peak) = peak_heap_during(|| execute(source, &prepared));
    output.unwrap_or_else(|error| panic!("{name}: {error}"));
    let peak = u64::try_from(peak).unwrap();
    assert!(
        peak <= peak_bytes,
        "{name} ({query}): peak heap {peak} > estimate {peak_bytes}"
    );
    if fit == Fit::Tight {
        assert!(
            peak_bytes <= 2 * peak + (2 << 20),
            "{name} ({query}): estimate {peak_bytes} > 2 × peak {peak} + 2 MiB"
        );
    }
}

fn png(image: &DynamicImage) -> Bytes {
    Bytes::from(encoded(image, ImageFormat::Png))
}

#[test]
fn rgba_png_resized_by_one_pixel_stays_within_the_estimate() {
    // Every stage at nearly full size: the decoded image, the premultiplied
    // copy, the vertical pass and the output during the resize; then the
    // PNG encoder.
    let rgba = DynamicImage::ImageRgba8(DynamicImage::ImageRgb8(noisy(2000, 2000)).to_rgba8());
    assert_render("png rgba 2000²", &png(&rgba), "w=1999", Fit::Tight);
}

#[test]
fn render_matrix_stays_within_the_estimate() {
    let rgb = DynamicImage::ImageRgb8(noisy(1000, 1000));
    let rgba = DynamicImage::ImageRgba8(rgb.to_rgba8());
    let (rgb_png, rgba_png) = (png(&rgb), png(&rgba));
    let gif = Bytes::from(encoded(&rgb, ImageFormat::Gif));
    let mut progressive = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut progressive, 90);
    encoder.set_progressive(true);
    encoder.set_sampling_factor(SamplingFactor::R_4_2_0);
    encoder
        .encode(rgb.as_bytes(), 1000, 1000, ColorType::Rgb)
        .unwrap();
    let progressive = Bytes::from(progressive);
    for (name, source, query, fit) in [
        ("rgb to jpg", &rgb_png, "w=999&fm=jpg", Fit::Tight),
        ("rgba to png", &rgba_png, "w=500&fm=png", Fit::Tight),
        ("upscale", &rgb_png, "w=2000&fm=jpg", Fit::Tight),
        (
            "rotate and blur",
            &rgb_png,
            "w=999&or=90&blur=20&fm=jpg",
            Fit::Tight,
        ),
        ("sharpen", &rgb_png, "w=999&sharp=50&fm=jpg", Fit::Tight),
        (
            "fill canvas",
            &rgb_png,
            "w=999&h=1500&fit=fill&bg=ff0000&fm=jpg",
            Fit::Tight,
        ),
        // `fm=gif` is served as PNG; a GIF source stays GIF.
        ("gif to gif", &gif, "w=999", Fit::Tight),
        (
            "progressive at 1/4",
            &progressive,
            "w=250&fm=pjpg",
            Fit::Tight,
        ),
        ("rgba to avif", &rgba_png, "w=300&fm=avif", Fit::Tight),
        ("rgba to webp", &rgba_png, "w=999&fm=webp", Fit::HoldsOnly),
    ] {
        assert_render(name, source, query, fit);
    }
}

#[test]
fn a_render_leaves_no_buffers_behind() {
    let rgba = DynamicImage::ImageRgba8(DynamicImage::ImageRgb8(noisy(1000, 1000)).to_rgba8());
    let source = png(&rgba);
    let prepared = prepared(&source, "w=999&fm=png");
    // The resizer's premultiplied and vertical-pass buffers (8 MB here)
    // must not outlive the render on its thread.
    let left = heap_left_by(|| drop(execute(&source, &prepared).unwrap()));
    assert!(left < 64 << 10, "{left} bytes outlived the render");
}
