//! Allocation budgets, counted
//! by `allocation-counter`'s per-thread counting allocator, which this test
//! binary links: deterministic numbers, not a clock.
//!
//! The filter path allocates nothing per document: evaluating the query
//! over 4n documents costs at most [`EXTRA_ALLOCATIONS`] more allocations
//! than over n (the result array growing by doubling), and its peak memory
//! grows only by the result array (one `Value` per match).

use allocation_counter::{AllocationInfo, measure};
use liberty_core::{Limits, QueryLimits};
use liberty_groq::{
    DateTime, EvalContext, MemorySource, ParseOptions, Sharing, Value, evaluate, parse, parse_with,
};
use serde_json::json;

/// The extra allocations 4× the documents may cost: the result array
/// doubles twice more, with slack.
const EXTRA_ALLOCATIONS: u64 = 8;

/// The peak bytes one more match may add: its `Value` in the result array,
/// up to three times while the array doubles (old and new buffer) and once
/// more for the final `Arc<[Value]>`. Nothing is retained per document.
const PEAK_BYTES_PER_MATCH: u64 = 4 * size_of::<Value>() as u64;

/// Sanity-shaped documents: two thirds posts, half of all published before
/// `$now`, half inside the square (0, 0)–(10, 10); every document has a
/// slug.
fn documents(n: usize) -> MemorySource {
    MemorySource::new(
        (0..n)
            .map(|i| {
                let year = if i % 2 == 0 { 2020 } else { 2030 };
                Value::from(json!({
                    "_id": format!("post-{i}"),
                    "_type": if i % 3 == 0 { "author" } else { "post" },
                    "slug": {"_type": "slug", "current": format!("post-{i}")},
                    "publishedAt": format!("{year}-01-01T00:00:00Z"),
                    "author": {"_type": "reference", "_ref": format!("post-{}", i / 2)},
                    "body": [{"_type": "block", "_key": "a", "children": []}],
                    "location": {"_type": "geopoint", "lat": i % 20, "lng": 5},
                }))
            })
            .collect(),
    )
}

/// Allocations of one evaluation of `query`, and how many it matched.
fn filter(query: &str, n: usize) -> (AllocationInfo, u64) {
    let query = parse(query).unwrap_or_else(|e| panic!("{e}"));
    let source = documents(n);
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.params
        .insert("now".into(), json!("2025-01-01T00:00:00Z"));
    let mut matched = 0;
    let info = measure(|| {
        let result = evaluate(&query, &source, &cx).unwrap_or_else(|e| panic!("{e}"));
        let Value::Array(items) = result else {
            panic!("not an array: {result:?}")
        };
        matched = items.len() as u64;
    });
    (info, matched)
}

/// Asserts the allocation budget of `query` from 2.5k to 10k documents.
fn assert_constant_allocations(query: &str) {
    let (small, small_matched) = filter(query, 2_500);
    let (large, large_matched) = filter(query, 10_000);
    assert!(small_matched > 0 && large_matched > small_matched);
    assert!(
        large.count_total <= small.count_total + EXTRA_ALLOCATIONS,
        "{query}: {} allocations at 10k documents, {} at 2.5k",
        large.count_total,
        small.count_total
    );
    let extra_matches = large_matched - small_matched;
    assert!(
        large.bytes_max <= small.bytes_max + extra_matches * PEAK_BYTES_PER_MATCH,
        "{query}: peak {} bytes at 10k documents, {} at 2.5k",
        large.bytes_max,
        small.bytes_max
    );
    assert_eq!(large.count_current, 0, "{query}: the evaluation leaks");
}

#[test]
fn filters_allocate_nothing_per_document() {
    assert_constant_allocations(r#"*[_type == "post" && defined(slug) && publishedAt < $now]"#);
}

#[test]
fn dereferences_allocate_nothing_per_document() {
    assert_constant_allocations(r#"*[_type == "post" && defined(author->slug)]"#);
}

/// A repeated reference list occupies one cache entry per query. Here
/// the ids stay fixed and the second disjunct grows the result with n.
#[test]
fn references_allocate_nothing_per_document() {
    assert_constant_allocations(
        "*[references(['post-0','post-1','a','b','c','d','e','f']) || _type == 'author']",
    );
}

#[test]
fn constant_geo_arguments_are_prepared_once() {
    assert_constant_allocations(concat!(
        r#"*[geo::contains(geo({"type": "Polygon", "#,
        r#""coordinates": [[[0, 0], [10, 0], [10, 10], [0, 10], [0, 0]]]}), location)]"#
    ));
}

/// An uncorrelated subquery is evaluated once (`lower::hoist`), not per
/// document: no allocation per document, though each use is charged steps.
/// (Peak memory grows with the shared array, one `Value` per author.)
#[test]
fn uncorrelated_subqueries_are_evaluated_once() {
    let query = "*[_type == 'post' && author._ref in *[_type == 'author']._id]";
    let (small, _) = filter(query, 2_500);
    let (large, _) = filter(query, 10_000);
    // Two growing arrays (the result and the shared one), each doubling.
    assert!(
        large.count_total <= small.count_total + 2 * EXTRA_ALLOCATIONS,
        "{query}: {} allocations at 10k documents, {} at 2.5k",
        large.count_total,
        small.count_total
    );
}

/// Peak bytes of one evaluation of `query` over `n` documents.
fn peak(query: &str, sharing: Sharing, n: usize) -> u64 {
    peak_within(query, sharing, n, Limits::DEFAULT.query).0
}

/// Peak bytes and result of one evaluation of `query` over `n` documents
/// under `limits`.
fn peak_within(query: &str, sharing: Sharing, n: usize, limits: QueryLimits) -> (u64, Value) {
    let options = ParseOptions {
        sharing,
        ..ParseOptions::default()
    };
    let query = parse_with(query, &options).unwrap_or_else(|e| panic!("{e}"));
    let source = documents(n);
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.limits = limits;
    let mut result = Value::Null;
    let info = measure(|| {
        result = evaluate(&query, &source, &cx).unwrap_or_else(|e| panic!("{e}"));
    });
    (info.bytes_max, result)
}

/// A shared subquery used once costs no memory the unshared run does not:
/// sibling streamed subqueries over one outer document (the common Studio
/// shape) keep nothing alive, where buffering each would hold every
/// projected document once per sibling.
#[test]
fn single_use_shared_subqueries_buffer_nothing() {
    let sibling = |name: &str, filter: &str| {
        format!("'{name}': *[_type == 'post']{{_id, author, body}}[{filter}]")
    };
    let query = format!(
        "*[_id == 'post-0']{{{}, {}, {}}}",
        sibling("a", "references(^._id)"),
        sibling("b", "author._ref == ^._id"),
        sibling("c", "_id == ^._id"),
    );
    let shared = peak(&query, Sharing::On, 10_000);
    let unshared = peak(&query, Sharing::Off, 10_000);
    assert!(
        shared <= 2 * unshared,
        "{query}: peak {shared} bytes shared, {unshared} unshared"
    );
}

/// SEC-1: the reuse cache holds at most its memory share in bytes. Six
/// shared arrays of an attribute of every author, each filtered per post:
/// unshared, one array is alive at a time; shared, the cache may keep them
/// only within `memory.cache`, so the peak stays within that share (and
/// the buffers doubling) above the unshared run.
#[test]
fn the_reuse_cache_holds_at_most_its_share() {
    let attributes = ["_id", "_type", "slug", "publishedAt", "author", "location"];
    let counts: Vec<String> = attributes
        .iter()
        .map(|a| format!("'{a}': count(*[_type == 'author'].{a}[@ != ^._id])"))
        .collect();
    let query = format!("*[_type == 'post'][0...4]{{{}}}", counts.join(", "));
    let mut limits = Limits::DEFAULT.query;
    limits.memory.cache = 16 << 10;
    let (shared, on) = peak_within(&query, Sharing::On, 10_000, limits);
    let (unshared, off) = peak_within(&query, Sharing::Off, 10_000, limits);
    assert_eq!(on, off, "{query}");
    let slack = 64 << 10;
    assert!(
        shared <= unshared + limits.memory.cache + slack,
        "{query}: peak {shared} bytes shared, {unshared} unshared"
    );
}

/// A reused stream larger than the cache allowance (`memory.cache` bytes
/// for the whole evaluation) is never cached: its buffer stops at the
/// allowance and the slot falls back to evaluating every use, with the
/// unshared result. Peak memory stays within the allowance's worth of
/// buffered elements above the unshared run, not the whole stream's.
#[test]
fn reused_streams_beyond_the_allowance_are_not_cached() {
    let query = concat!(
        "*[_type == 'author' && _id in ['post-0', 'post-3', 'post-6']]",
        "{'a': *[_type == 'post'][author._ref == ^._id]._id}"
    );
    let mut limits = Limits::DEFAULT.query;
    limits.memory.cache = 1_000 * Value::HELD_BYTES;
    let (shared, on) = peak_within(query, Sharing::On, 10_000, limits);
    let (unshared, off) = peak_within(query, Sharing::Off, 10_000, limits);
    assert_eq!(on, off, "{query}");
    // A buffered element holds at least `HELD_BYTES` of the allowance, and
    // at most its `Value`, its charge and the buffers doubling.
    let allowance = limits.memory.cache / Value::HELD_BYTES * PEAK_BYTES_PER_MATCH;
    assert!(
        shared <= unshared + allowance,
        "{query}: peak {shared} bytes shared, {unshared} unshared"
    );
}

#[test]
fn compiled_match_borrows_ascii_subjects() {
    let pattern = liberty_groq::MatchPattern::new(&Value::from("a* c*t")).expect("string pattern");
    let title = Value::from("ALPINE report, mountain cAt");
    let cost = measure(|| {
        for _ in 0..10_000 {
            assert!(pattern.matches(&title));
        }
    });
    assert_eq!(cost.count_total, 0, "{cost:?}");
}
