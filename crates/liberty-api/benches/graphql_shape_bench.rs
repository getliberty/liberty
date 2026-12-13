//! Benchmarks direct GROQ-to-GraphQL response serialization against the legacy
//! 3-copy JSON round-trip (`graphql/result-json-roundtrip`).
//! Run: `cargo bench -p liberty-api --bench graphql_shape`.

mod graphql_shape;

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use graphql_shape::fixture;

fn bench_graphql_shape(c: &mut Criterion) {
    let compiled = fixture::compile_feed();
    for rows in [100_usize, 1_000] {
        let value = fixture::groq_result(rows);
        let legacy = fixture::encode_legacy_roundtrip(&compiled, &value);
        let direct = fixture::encode_direct(&compiled, &value);
        assert_eq!(
            direct, legacy,
            "direct shaping must match legacy JSON round-trip byte for byte ({rows} rows)"
        );

        let mut group = c.benchmark_group(format!("graphql_shape_{rows}_rows"));
        group.bench_function("legacy_json_roundtrip", |b| {
            b.iter(|| fixture::encode_legacy_roundtrip(black_box(&compiled), black_box(&value)));
        });
        group.bench_function("direct_groq_value", |b| {
            b.iter(|| fixture::encode_direct(black_box(&compiled), black_box(&value)));
        });
        group.finish();
    }
}

criterion_group!(benches, bench_graphql_shape);
criterion_main!(benches);
