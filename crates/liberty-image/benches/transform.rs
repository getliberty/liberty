//! Decode / resize / encode timings for a 4000×3000 JPEG → 800 px wide WebP.
//!
//! Run with `cargo bench -p liberty-image --bench transform`.

use std::hint::black_box;
use std::io::Write;

use bytes::Bytes;
use criterion::{Criterion, criterion_group, criterion_main};
use image::{DynamicImage, Rgb, RgbImage};
use liberty_image::compat::CompatPolicy;
use liberty_image::encode::{OutputFormat, SourceFormat, quality};
use liberty_image::exec::{AssetMeta, ExecOptions, decode, encode, encode_avif, render, transform};
use liberty_image::metadata::{MetadataWants, extract};
use liberty_image::params::TransformParams;
use liberty_image::plan::{PlanLimits, Size, plan};

/// A photo-like 4000×3000 JPEG: smooth gradients plus deterministic texture.
fn source_jpeg() -> Vec<u8> {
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

fn bench(c: &mut Criterion) {
    let jpeg = Bytes::from(source_jpeg());
    let params = TransformParams::parse("w=800&fm=webp").unwrap();
    let options = ExecOptions::default();
    let planned = plan(
        &params,
        Size::new(4000, 3000),
        PlanLimits::default(),
        &CompatPolicy::default(),
    )
    .unwrap();
    let shrink = planned.max_shrink();
    let full = decode(&jpeg, SourceFormat::Jpeg, 1, u64::MAX).unwrap();
    let scaled = decode(&jpeg, SourceFormat::Jpeg, shrink, u64::MAX).unwrap();
    let resized: DynamicImage = render(scaled.clone(), &planned, true).unwrap().image;
    let q = quality(OutputFormat::Webp, None);
    let mut report = std::io::stderr().lock();
    for speed in [6, 7, 8] {
        let size = encode_avif(&resized, 60, speed).unwrap().len();
        writeln!(report, "avif q60 speed {speed}: {size} bytes").unwrap();
    }
    writeln!(
        report,
        "webp q75: {} bytes",
        encode(&resized, OutputFormat::Webp, q, None).unwrap().len()
    )
    .unwrap();

    let mut group = c.benchmark_group("4000x3000 jpeg -> 800w webp");
    group.sample_size(10);
    group.bench_function("decode full", |b| {
        b.iter(|| decode(black_box(&jpeg), SourceFormat::Jpeg, 1, u64::MAX).unwrap());
    });
    group.bench_function("decode full (image crate, zune-jpeg)", |b| {
        b.iter(|| image::load_from_memory(black_box(&jpeg)).unwrap());
    });
    group.bench_function(format!("decode 1/{shrink} (DCT)"), |b| {
        b.iter(|| decode(black_box(&jpeg), SourceFormat::Jpeg, shrink, u64::MAX).unwrap());
    });
    group.bench_function("render from full decode", |b| {
        b.iter(|| render(black_box(full.clone()), &planned, true).unwrap());
    });
    group.bench_function("render from DCT decode", |b| {
        b.iter(|| render(black_box(scaled.clone()), &planned, true).unwrap());
    });
    group.bench_function("encode webp q75", |b| {
        b.iter(|| encode(black_box(&resized), OutputFormat::Webp, q, None).unwrap());
    });
    for speed in [6, 7, 8] {
        group.bench_function(format!("encode avif q60 speed {speed}"), |b| {
            b.iter(|| encode_avif(black_box(&resized), 60, speed).unwrap());
        });
    }
    group.bench_function("encode jpeg q75 (jpeg-encoder)", |b| {
        let jpeg_format = OutputFormat::Jpeg { progressive: false };
        b.iter(|| encode(black_box(&resized), jpeg_format, Some(75), None).unwrap());
    });
    group.bench_function("encode jpeg q75 (image crate)", |b| {
        let rgb = resized.to_rgb8();
        b.iter(|| {
            let mut out = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 75)
                .encode_image(black_box(&rgb))
                .unwrap();
            out
        });
    });
    group.bench_function("transform end-to-end", |b| {
        b.iter(|| transform(black_box(&jpeg), &params, None, &options).unwrap());
    });
    group.bench_function("transform passthrough (w=4000)", |b| {
        let identity = TransformParams::parse("w=4000").unwrap();
        b.iter(|| transform(black_box(&jpeg), &identity, None, &options).unwrap());
    });
    group.bench_function("upload metadata (lqip+blurhash+palette)", |b| {
        b.iter(|| {
            let meta = AssetMeta::probe(black_box(&jpeg)).unwrap();
            extract(&jpeg, &meta, MetadataWants::default(), u64::MAX).unwrap()
        });
    });
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
