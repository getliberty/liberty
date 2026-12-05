//! Scaling: the work of a query on
//! 4n documents against n, counted in evaluation steps, a deterministic
//! counter (the machine's load does not change it). Linear workloads must
//! stay within [`LINEAR`] of 4×.

use liberty_groq::{
    DateTime, Error, EvalContext, Indexing, LimitExceeded, MemorySource, ParseOptions, Value,
    evaluate, parse_with,
};
use serde_json::json;

/// The bound on `steps(4n) / steps(n)` for a linear workload: 4 plus
/// slack for fixed per-query work.
const LINEAR: f64 = 4.2;

/// Sanity-shaped documents: half `post`s with an author reference and a
/// slug, half `author`s.
fn documents(n: usize) -> MemorySource {
    MemorySource::new(
        (0..n)
            .map(|i| {
                Value::from(if i % 2 == 0 {
                    json!({
                        "_id": format!("post-{i}"), "_type": "post", "n": i,
                        "slug": {"current": format!("p{i}")},
                        "author": {"_ref": format!("author-{}", i + 1)},
                    })
                } else {
                    json!({"_id": format!("author-{i}"), "_type": "author", "name": format!("A{i}")})
                })
            })
            .collect(),
    )
}

/// The steps `query` takes: the smallest step limit it succeeds under.
fn steps(query: &str, source: &MemorySource, indexing: Indexing) -> u64 {
    let options = ParseOptions {
        indexing,
        ..ParseOptions::default()
    };
    let parsed = parse_with(query, &options).unwrap_or_else(|e| panic!("{query}: {e}"));
    let run = |max_steps: u64| {
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.limits.max_steps = max_steps;
        evaluate(&parsed, source, &cx)
    };
    let (mut low, mut high) = (0_u64, 1_u64);
    loop {
        match run(high) {
            Ok(_) => break,
            Err(Error::Limit(LimitExceeded::Steps { .. })) => {
                low = high;
                high *= 2;
            }
            Err(other) => panic!("{query}: {other}"),
        }
    }
    // Invariant: `low` fails (or is 0), `high` succeeds.
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        match run(mid) {
            Ok(_) => high = mid,
            Err(Error::Limit(LimitExceeded::Steps { .. })) => low = mid,
            Err(other) => panic!("{query}: {other}"),
        }
    }
    high
}

fn growth(query: &str, n: usize) -> f64 {
    growth_with(query, n, Indexing::On)
}

fn growth_with(query: &str, n: usize, indexing: Indexing) -> f64 {
    growth_on(query, n, indexing, documents)
}

#[expect(clippy::cast_precision_loss, reason = "step counts are far below 2^53")]
fn growth_on(query: &str, n: usize, indexing: Indexing, source: fn(usize) -> MemorySource) -> f64 {
    let small = steps(query, &source(n), indexing);
    let large = steps(query, &source(4 * n), indexing);
    large as f64 / small as f64
}

#[test]
fn filters_scale_linearly() {
    let query = "*[_type == 'post' && defined(slug) && n < 1000000]";
    let ratio = growth(query, 500);
    assert!(ratio <= LINEAR, "{query}: {ratio}");
}

#[test]
fn order_scales_as_n_log_n_in_steps() {
    // A step per key evaluation, and the sort's `n·⌈log₂ n⌉` comparisons
    // charged as steps (SEC-15): 250 posts against 1,000.
    let query = "*[_type == 'post'] | order(n desc)[0...10]";
    let log = |n: u32| f64::from(n.bit_width());
    let bound = LINEAR * log(1_000) / log(250);
    let ratio = growth(query, 500);
    assert!(ratio <= bound, "{query}: {ratio} > {bound}");
}

#[test]
fn dereference_joins_scale_linearly() {
    let query = "*[_type == 'post']{'author': author->name}";
    let ratio = growth(query, 500);
    assert!(ratio <= LINEAR, "{query}: {ratio}");
}

/// A correlated subquery scans every document per element: quadratic
/// without the index (`Indexing::Off`). With it (`eval::join`), each
/// evaluation after the first looks its key up: linear, the index built
/// once.
#[test]
fn correlated_key_joins_scale_linearly_with_the_index() {
    let correlated = "*[_type == 'post' && count(*[_id == ^.author._ref]) > 0]";
    let ratio = growth_with(correlated, 100, Indexing::Off);
    assert!(ratio > 12.0, "unindexed {correlated}: {ratio}");
    let ratio = growth_with(correlated, 100, Indexing::On);
    assert!(ratio <= LINEAR, "indexed {correlated}: {ratio}");
}

/// `in` an uncorrelated subquery's list: the list is shared
/// (`lower::hoist`) and hashed once its `in` meets it again
/// (`eval::nodes::operator::member`), so each post is one probe, not a scan of the
/// authors: linear, where scanning is quadratic.
#[test]
fn membership_in_a_shared_list_scales_linearly() {
    let query = "*[_type == 'post' && author._ref in *[_type == 'author']._id]";
    let ratio = growth(query, 250);
    assert!(ratio <= LINEAR, "{query}: {ratio}");
}

const REFERENCES_AUTHORS: &str = "count(*[references(*[_type == 'author']._id)])";

/// Grow the number of referring posts and the list of author ids together.
/// Reading or rescanning the entire shared argument per row is quadratic.
#[test]
fn references_to_a_shared_list_scale_linearly() {
    let ratio = growth(REFERENCES_AUTHORS, 250);
    assert!(ratio <= LINEAR, "{REFERENCES_AUTHORS}: {ratio}");
}

/// Grow one document's references with the shared id list. A set built
/// only on the next document would miss this case entirely.
#[test]
fn references_in_one_wide_document_scale_linearly() {
    let wide = |n: usize| {
        let refs: Vec<_> = (0..n)
            .map(|i| json!({"_ref": format!("missing-{i}")}))
            .collect();
        let mut rows = vec![Value::from(json!({"refs": refs}))];
        rows.extend(
            (0..n).map(|i| Value::from(json!({"_type":"author", "_id":format!("id-{i}")}))),
        );
        MemorySource::new(rows)
    };
    let ratio = growth_on(REFERENCES_AUTHORS, 100, Indexing::On, wide);
    assert!(ratio <= LINEAR, "{REFERENCES_AUTHORS}: {ratio}");
}
