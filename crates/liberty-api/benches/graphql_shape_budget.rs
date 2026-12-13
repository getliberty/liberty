//! Allocation budget test for `graphql/result-json-roundtrip`: measures heap
//! allocations and bytes of direct GROQ-to-GraphQL serialization vs the legacy
//! 3-copy JSON round-trip.
//! Print numbers: `cargo test -p liberty-api --test graphql_shape_budget -- --nocapture`.

mod graphql_shape;

use graphql_shape::fixture;

#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

#[test]
fn direct_graphql_shaping_eliminates_per_row_allocations() {
    let compiled = fixture::compile_feed();
    let value = fixture::groq_result(1_000);

    let legacy_profiler = dhat::Profiler::builder().testing().build();
    let legacy_bytes = fixture::encode_legacy_roundtrip(&compiled, &value);
    let legacy_stats = dhat::HeapStats::get();
    drop(legacy_profiler);

    let direct_profiler = dhat::Profiler::builder().testing().build();
    let direct_bytes = fixture::encode_direct(&compiled, &value);
    let direct_stats = dhat::HeapStats::get();
    drop(direct_profiler);

    assert_eq!(
        direct_bytes, legacy_bytes,
        "direct shaping must match legacy round-trip byte for byte"
    );
    println!(
        "graphql_shape 1000 rows ({} bytes JSON):\n  legacy: {} allocs, {} total B, {} peak B\n  direct: {} allocs, {} total B, {} peak B",
        direct_bytes.len(),
        legacy_stats.total_blocks,
        legacy_stats.total_bytes,
        legacy_stats.max_bytes,
        direct_stats.total_blocks,
        direct_stats.total_bytes,
        direct_stats.max_bytes,
    );

    // Direct serialization allocates only the output Vec<u8> growth (O(log bytes),
    // independent of row count), whereas the legacy path allocated per key/value.
    assert!(
        direct_stats.total_blocks <= 32,
        "expected O(log output_bytes) allocs for direct shaping, got {}",
        direct_stats.total_blocks
    );
    assert!(
        direct_stats.total_blocks * 100 < legacy_stats.total_blocks,
        "expected >100x fewer allocs than legacy ({} vs {})",
        direct_stats.total_blocks,
        legacy_stats.total_blocks
    );
}
