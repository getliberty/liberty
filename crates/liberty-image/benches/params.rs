//! Parse + plan + cache key of a transform URL (workload I6 in the M4
//! plan: ≤ 2 µs, no allocation after warm-up except the key).
//!
//! Run with `cargo bench -p liberty-image --bench params`.
//!
//! Owner: M4 Task A7. A0 created this bench target with one parse
//! workload so that the target and its manifest entry exist before wave 1.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_image::params::TransformParams;

/// A Studio-shaped URL with ten parameters.
const QUERY: &str =
    "w=800&h=600&fit=crop&crop=focalpoint&fp-x=0.4&fp-y=0.6&auto=format&q=75&dpr=2&bg=fff";

fn parse(c: &mut Criterion) {
    c.bench_function("params/parse_10", |b| {
        b.iter(|| TransformParams::parse(black_box(QUERY)));
    });
}

criterion_group!(benches, parse);
criterion_main!(benches);
