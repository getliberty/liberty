//! What the index allowance (the join share) holds: domains, indexes
//! and key sets that do not fit fall back to the scan, and room others
//! hold for a while comes back.

use liberty_core::{Limits, QueryLimits};
use serde_json::json;

use super::{Built, JOIN, cast, run, run_within, slots_after};
use crate::eval::{EvalContext, Evaluator};
use crate::source::MemorySource;
use crate::value::{DateTime, Value};
use crate::{Indexing, ParseOptions, Sharing, parse_with};

/// SEC-1: the index allowance is the join share of the evaluation's
/// memory, not a second copy of its output share.
#[test]
fn joins_draw_on_their_own_share() {
    let source = MemorySource::default();
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.limits.memory.output = 1 << 20;
    cx.limits.memory.join = 100;
    let mut ev = Evaluator::new(&source, &cx);
    assert_eq!(ev.join().index_allowance.left(), 100);
}

/// The default limits with `bytes` for the joins.
fn join_bytes(bytes: u64) -> QueryLimits {
    let mut limits = Limits::DEFAULT.query;
    limits.memory.join = bytes;
    limits
}

#[test]
fn an_index_over_the_allowance_falls_back_to_scanning() {
    let source = cast(20, 2_000);
    // Room for the results, not for a domain of 2,000 people: the filter
    // learns the room a domain needs, records none and scans, with the
    // scan's result.
    let on = (Sharing::On, Indexing::On);
    let (tight, _, slots) = slots_after(JOIN, on, join_bytes(60_000), &source, 1);
    assert!(slots[0].domain.room > 0);
    assert!(!matches!(slots[0].domain.built, Built::Ready(_)));
    let (scanned, _) = run(JOIN, (Sharing::On, Indexing::Off), &source);
    assert_eq!(tight, scanned);
    let (_, _, roomy) = slots_after(JOIN, on, Limits::DEFAULT.query, &source, 1);
    assert!(matches!(roomy[0].domain.built, Built::Ready(_)));
}

/// Three nested indexed filters, each keyed by its parent's 40-element
/// cast array, counted: the keys hold more than the results.
const NESTED: &str = "*[_type == 'movie']{'a': count(*[_type == 'person' && _id in ^.cast[].person._ref]\
    {'b': count(*[_type == 'movie' && ^._id in cast[].person._ref]\
    {'c': count(*[_type == 'person' && _id in ^.cast[].person._ref])})})}";

/// `NESTED`'s outcome with `sharing` and `indexing` with `bytes` for its output and its joins.
fn bytes_limited(
    (sharing, indexing): (Sharing, Indexing),
    bytes: u64,
    source: &MemorySource,
) -> String {
    let options = ParseOptions {
        sharing,
        indexing,
        ..ParseOptions::default()
    };
    let query = parse_with(NESTED, &options).unwrap_or_else(|e| panic!("{e}"));
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.limits.memory.output = bytes;
    cx.limits.memory.join = bytes;
    match crate::evaluate(&query, source, &cx) {
        Ok(value) => value.to_json().to_string(),
        Err(error) => format!("error: {error:?}"),
    }
}

/// Held key sets reserve from the index allowance (`keys`): under exactly
/// the bytes the naive run needs, nested key sets do not all fit, and the
/// indexed runs still pass with the same result.
#[test]
fn nested_keys_under_a_small_allowance_pass_where_the_scan_passes() {
    let source = cast(3, 60);
    let naive = (Sharing::Off, Indexing::Off);
    let passes = |bytes| !bytes_limited(naive, bytes, &source).starts_with("error");
    let (mut low, mut high) = (0_u64, 1_u64 << 20);
    assert!(passes(high));
    // Invariant: `low` fails, `high` passes.
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if passes(mid) {
            high = mid;
        } else {
            low = mid;
        }
    }
    for options in [(Sharing::On, Indexing::On), (Sharing::Off, Indexing::On)] {
        assert_eq!(
            bytes_limited(options, high, &source),
            bytes_limited(naive, high, &source),
            "{options:?} at {high} bytes"
        );
    }
}

/// One group naming 4 of 20 movies and 1,000 ids that name none, then 29
/// naming 2 movies each; each movie casts 40 of 400 people.
fn groups() -> MemorySource {
    let movie = |m: usize| {
        let cast: Vec<_> = (0..40)
            .map(|i| json!({"person": {"_ref": format!("p{}", (m * 7 + i) % 400)}}))
            .collect();
        json!({"_id": format!("m{m}"), "_type": "movie", "cast": cast})
    };
    let person = |p: usize| json!({"_id": format!("p{p}"), "_type": "person"});
    let movies = |g: usize| [format!("m{}", g % 20), format!("m{}", (g + 5) % 20)];
    let group = |g: usize| json!({"_id": format!("g{g}"), "_type": "g", "ms": movies(g)});
    let mut many: Vec<_> = (0..4).map(|m| format!("m{m}")).collect();
    many.extend((0..1_000).map(|k| format!("x{k}")));
    let first = json!({"_id": "g0", "_type": "g", "ms": many});
    MemorySource::new(
        std::iter::once(first)
            .chain((1..30).map(group))
            .chain((0..20).map(movie))
            .chain((0..400).map(person))
            .map(Value::from)
            .collect(),
    )
}

/// Per group, its movies, and per movie, its cast.
const GROUPED: &str = "*[_type == 'g']{'n': count(*[_type == 'movie' && _id in ^.ms[]]\
    {'c': count(*[_type == 'person' && _id in ^.cast[].person._ref])})}";

/// The steps of [`GROUPED`] with `indexing` (sharing on) with `bytes` for its output and its joins.
fn steps_within(indexing: Indexing, bytes: u64) -> (Value, u64) {
    let mut limits = join_bytes(bytes);
    limits.memory.output = bytes;
    run_within(GROUPED, (Sharing::On, indexing), limits, &groups())
}

/// The people filter is first considered for its index, and first
/// records it, while the first group's 1,004 movie keys hold most of the
/// index allowance; the room comes back when that evaluation ends, and a
/// later group's evaluation builds the index (`scan`, `Room`).
#[test]
fn an_index_first_considered_while_keys_are_held_is_built_later() {
    // Room for the domains, the people index and a small key set; not
    // for the index beside the first group's keys.
    let bytes = 80_000;
    let (indexed, with_index) = steps_within(Indexing::On, bytes);
    let (scanned, without) = steps_within(Indexing::Off, bytes);
    assert_eq!(indexed, scanned);
    assert!(
        without > 5 * with_index,
        "{without} steps scanned, {with_index} indexed"
    );
}

/// A key set the index allowance cannot hold (the first group's 1,004
/// movie ids, or every set when nothing fits) is read through the
/// `Invariant` cell sharing put it in, and its `in` probes that cell's
/// set, as the shared scan does: the indexed run never charges more steps
/// than the shared scan (audit row `groq/unheld-keys-outspend-cells`:
/// 3,234,948 steps against 1,287,939 at 1,000 bytes before).
#[test]
fn unheld_keys_charge_no_more_than_the_shared_scan() {
    let source = groups();
    for bytes in [1_000, 5_000, 30_000] {
        let limits = join_bytes(bytes);
        let (indexed, with_index) =
            run_within(GROUPED, (Sharing::On, Indexing::On), limits, &source);
        let (scanned, without) = run_within(GROUPED, (Sharing::On, Indexing::Off), limits, &source);
        assert_eq!(indexed, scanned);
        assert!(
            with_index <= without,
            "{with_index} steps indexed, {without} scanned at {bytes} bytes"
        );
    }
}

/// The first group names 4 movies and 300 ids of 100 characters, which
/// its movie filter holds while the people filter first records its
/// domain; each later group names one of 20 movies. 400 people.
fn long_keys() -> MemorySource {
    let movie = |m: usize| json!({"_id": format!("m{m}"), "_type": "movie", "k": m});
    let person = |p: usize| json!({"_id": format!("p{p}"), "_type": "person", "n": p});
    let group =
        |g: usize| json!({"_id": format!("g{g}"), "_type": "g", "ms": [format!("m{}", g % 20)]});
    let mut many: Vec<_> = (0..4).map(|m| format!("m{m}")).collect();
    many.extend((0..300).map(|k| format!("{k:0>100}")));
    let first = json!({"_id": "g0", "_type": "g", "ms": many});
    MemorySource::new(
        std::iter::once(first)
            .chain((1..30).map(group))
            .chain((0..20).map(movie))
            .chain((0..400).map(person))
            .map(Value::from)
            .collect(),
    )
}

/// A domain recording that runs out while enclosing key sets hold the
/// allowance is recorded again once their room comes back, as an index
/// is (`slot::Attempt`): the people filter (slot 1) ends with its domain.
#[test]
fn a_domain_first_recorded_while_keys_are_held_is_recorded_later() {
    let query = "*[_type == 'g']{'n': count(*[_type == 'movie' && _id in ^.ms[]]\
        {'c': count(*[_type == 'person' && n < ^.k])})}";
    let source = long_keys();
    let on = (Sharing::On, Indexing::On);
    let (indexed, _, slots) = slots_after(query, on, join_bytes(40_000), &source, 2);
    assert!(slots[1].domain.room > 0, "the first recording ran out");
    assert!(matches!(slots[1].domain.built, Built::Ready(_)));
    let (scanned, _) = run(query, (Sharing::On, Indexing::Off), &source);
    assert_eq!(indexed, scanned);
}
