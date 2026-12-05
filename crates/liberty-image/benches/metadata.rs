//! Upload metadata timings and allocations: a 12 MP JPEG with the default
//! wants, a PNG with alpha, and a 10 MB PNG.
//!
//! Run with `cargo bench -p liberty-image --bench metadata`. Before the
//! timings, one `extract` per input is measured with the counting allocator
//! and printed as `allocations`, `bytes allocated` and `peak live bytes`.

use std::alloc::System;
use std::hint::black_box;

use criterion::{Criterion, criterion_group};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use liberty_core::Limits;
use liberty_image::exec::AssetMeta;
use liberty_image::metadata::{ImageMetadata, MetaField, MetadataWants, extract, svg_size};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static ALLOCATOR: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// A photo-like 12 MP (4000×3000) JPEG: gradients plus deterministic texture.
fn photo_jpeg() -> Vec<u8> {
    let image = RgbImage::from_fn(4000, 3000, |x, y| {
        let noise = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503)) % 48;
        let channel = |base: u32| u8::try_from((base + noise).min(255)).unwrap_or(u8::MAX);
        Rgb([
            channel(x * 200 / 4000),
            channel(y * 200 / 3000),
            channel((x + y) * 100 / 7000),
        ])
    });
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, 85)
        .encode(image.as_raw(), 4000, 3000, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    out
}

/// A 1024×768 PNG with a soft alpha ramp.
fn alpha_png() -> Vec<u8> {
    let image = RgbaImage::from_fn(1024, 768, |x, y| {
        Rgba([
            u8::try_from(x / 4).unwrap_or(u8::MAX),
            u8::try_from(y / 3).unwrap_or(u8::MAX),
            128,
            u8::try_from((x + y) / 8).unwrap_or(u8::MAX),
        ])
    });
    encode_png(&DynamicImage::ImageRgba8(image))
}

/// A ≈ 10 MB PNG: incompressible noise, so file size tracks pixel count.
fn big_png() -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let image = RgbImage::from_fn(1800, 1900, |_, _| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let [a, b, c, ..] = state.to_le_bytes();
        Rgb([a, b, c])
    });
    encode_png(&DynamicImage::ImageRgb8(image))
}

fn encode_png(image: &DynamicImage) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

fn inputs() -> Vec<(&'static str, Vec<u8>, MetadataWants)> {
    let default = MetadataWants::default();
    let everything = default
        .with(MetaField::Exif)
        .with(MetaField::Image)
        .with(MetaField::Location);
    vec![
        ("jpeg_12mp_default", photo_jpeg(), default),
        ("jpeg_12mp_none", photo_jpeg(), MetadataWants::NONE),
        ("png_alpha_default", alpha_png(), default),
        ("png_10mb_default", big_png(), default),
        ("png_10mb_with_exif_wants", big_png(), everything),
    ]
}

const SVG: &[u8] = br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 480"><rect width="10" height="10"/></svg>"#;

/// Upload metadata as an upload computes it: one probe, then `extract`.
fn upload_metadata(bytes: &[u8], wants: MetadataWants, max_pixels: u64) -> ImageMetadata {
    let meta = AssetMeta::probe(bytes).unwrap();
    extract(bytes, &meta, wants, max_pixels).unwrap()
}

/// One probe and `extract` per input under the counting allocator.
#[expect(
    clippy::print_stdout,
    reason = "the allocation counts are this bench's output (recorded in docs/performance.md)"
)]
fn report_allocations(inputs: &[(&'static str, Vec<u8>, MetadataWants)]) {
    let max_pixels = Limits::DEFAULT.image.max_input_pixels;
    for (name, bytes, wants) in inputs {
        let region = Region::new(ALLOCATOR);
        black_box(upload_metadata(black_box(bytes), *wants, max_pixels));
        let stats = region.change();
        println!(
            "alloc {name}: {} allocations, {} bytes allocated ({} bytes input)",
            stats.allocations,
            stats.bytes_allocated,
            bytes.len()
        );
    }
    let region = Region::new(ALLOCATOR);
    black_box(svg_size(black_box(SVG)).unwrap());
    let stats = region.change();
    println!(
        "alloc svg_size: {} allocations, {} bytes allocated",
        stats.allocations, stats.bytes_allocated
    );
}

fn bench(c: &mut Criterion) {
    let inputs = inputs();
    report_allocations(&inputs);
    let max_pixels = Limits::DEFAULT.image.max_input_pixels;
    let mut group = c.benchmark_group("metadata");
    group.sample_size(10);
    for (name, bytes, wants) in &inputs {
        group.bench_function(*name, |b| {
            b.iter(|| upload_metadata(black_box(bytes), *wants, max_pixels));
        });
    }
    group.bench_function("svg_size", |b| b.iter(|| svg_size(black_box(SVG)).unwrap()));
    group.finish();
}

criterion_group!(benches, bench);

fn main() {
    benches();
    Criterion::default().configure_from_args().final_summary();
}
