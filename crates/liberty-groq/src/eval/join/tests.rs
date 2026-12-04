//! The work cells and indexes save, counted in steps (a deterministic
//! counter): each value is checked against the run without them; what
//! the index allowance holds: `memory`.

use liberty_core::{Limits, QueryLimits};
use serde_json::json;

use super::index::Built;
use super::slot::Slot;
use crate::eval::{Budget, EvalContext, Evaluator, Scope};
use crate::lower::bind;
use crate::source::MemorySource;
use crate::value::{DateTime, Value};
use crate::{Indexing, ParseOptions, Sharing, parse_with};

/// `query`'s value and the steps it took, with `sharing` and `indexing`.
fn run(query: &str, options: (Sharing, Indexing), source: &MemorySource) -> (Value, u64) {
    run_within(query, options, Limits::DEFAULT.query, source)
}

/// [`run`] under `limits`.
fn run_within(
    query: &str,
    options: (Sharing, Indexing),
    limits: QueryLimits,
    source: &MemorySource,
) -> (Value, u64) {
    let (value, steps, _) = slots_after(query, options, limits, source, 0);
    (value, steps)
}

/// [`run_within`], and the state the first `count` `Indexed` slots ended
/// with.
fn slots_after(
    query: &str,
    (sharing, indexing): (Sharing, Indexing),
    limits: QueryLimits,
    source: &MemorySource,
    count: usize,
) -> (Value, u64, Vec<Slot>) {
    let options = ParseOptions {
        sharing,
        indexing,
        ..ParseOptions::default()
    };
    let query = parse_with(query, &options).unwrap_or_else(|e| panic!("{query}: {e}"));
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.limits = limits;
    let mut budget = Budget::new(cx.limits);
    let bound = bind(query.ir(), &cx, &mut budget).unwrap_or_else(|e| panic!("{e}"));
    let mut evaluator = Evaluator::with_params(source, &cx, budget, &bound.params);
    let value = evaluator
        .eval(&bound.ir.root, &Scope::root(&Value::Null))
        .unwrap_or_else(|e| panic!("{e}"));
    let slots = (0..count)
        .map(|slot| evaluator.join().scans.take(slot))
        .collect();
    (value, evaluator.steps(), slots)
}

/// `movies` movies, each casting 40 of `people` people (a reference
/// each), the people after them.
fn cast(movies: usize, people: usize) -> MemorySource {
    let movie = |m: usize| {
        let cast: Vec<_> = (0..40)
            .map(|i| json!({"person": {"_ref": format!("p{}", (m * 7 + i) % people)}}))
            .collect();
        json!({"_id": format!("m{m}"), "_type": "movie", "cast": cast})
    };
    let person = |p: usize| json!({"_id": format!("p{p}"), "_type": "person", "n": p});
    MemorySource::new(
        (0..movies)
            .map(movie)
            .chain((0..people).map(person))
            .map(Value::from)
            .collect(),
    )
}

const JOIN: &str =
    "*[_type == 'movie']{'cast': *[_type == 'person' && _id in ^.cast[].person._ref]._id}";

#[test]
fn an_invariant_is_evaluated_once_per_filter_evaluation() {
    let source = cast(1, 400);
    // A scalar invariant: a reuse is charged by the size of what it hands
    // out (`eval::reuse`), one step here, so the steps count evaluations.
    let query =
        "*[_type == 'movie']{'few': *[_type == 'person' && n < count(^.cast[].person)]._id}";
    let (cached, with_cells) = run(query, (Sharing::On, Indexing::Off), &source);
    let (plain, without) = run(query, (Sharing::Off, Indexing::Off), &source);
    assert_eq!(cached, plain);
    // Without the cell, `count(^.cast[].person)` (40 elements, a few steps
    // each) is evaluated for each of the 400 people; with it, once.
    assert!(
        without > 5 * with_cells,
        "{without} steps uncached, {with_cells} cached"
    );
}

#[test]
fn the_first_evaluation_builds_only_its_domain() {
    let source = cast(1, 400);
    let (indexed, with_index) = run(JOIN, (Sharing::On, Indexing::On), &source);
    let (scanned, without) = run(JOIN, (Sharing::On, Indexing::Off), &source);
    assert_eq!(indexed, scanned);
    // The domain pass reads `_type` once per document, as the scan does;
    // the people it keeps read it again in the predicate (a step and its
    // bytes each): at most a twentieth more, and no term index.
    assert!(
        with_index <= without + without / 20,
        "{with_index} steps with the index, {without} without"
    );
}

#[test]
fn a_join_of_expressions_looks_each_key_up() {
    // `^.name == title + ' C'`: an expression of the document, indexed
    // once over the domain, against one of the enclosing element.
    let title = |i: usize| json!({"_id": format!("t{i}"), "_type": "t", "title": format!("x{i}")});
    let name = |i: usize| json!({"_id": format!("c{i}"), "_type": "c", "name": format!("x{i} C")});
    let source = MemorySource::new(
        (0..300)
            .map(title)
            .chain((0..30).map(name))
            .map(Value::from)
            .collect(),
    );
    let query = "*[_type == 'c']{'t': *[_type == 't' && ^.name == title + ' C']._id}";
    let (indexed, with_index) = run(query, (Sharing::On, Indexing::On), &source);
    let (scanned, without) = run(query, (Sharing::On, Indexing::Off), &source);
    assert_eq!(indexed, scanned);
    assert!(
        without > 5 * with_index,
        "{without} steps scanned, {with_index} indexed"
    );
}

#[test]
fn later_evaluations_test_only_the_candidates() {
    let source = cast(20, 2_000);
    let (indexed, with_index) = run(JOIN, (Sharing::On, Indexing::On), &source);
    let (scanned, without) = run(JOIN, (Sharing::On, Indexing::Off), &source);
    assert_eq!(indexed, scanned);
    // Scanned: 20 × 2,020 documents tested. Indexed: one scan, one build
    // (about 2 × 2,020), then 19 × 40 candidates.
    assert!(
        without > 5 * with_index,
        "{without} steps scanned, {with_index} indexed"
    );
}

#[test]
fn references_are_looked_up_by_the_id_they_name() {
    let source = cast(200, 2_000);
    let query =
        "*[_type == 'person'][0...50]{'movies': *[_type == 'movie' && references(^._id)]._id}";
    let (indexed, with_index) = run(query, (Sharing::On, Indexing::On), &source);
    let (scanned, without) = run(query, (Sharing::On, Indexing::Off), &source);
    assert_eq!(indexed, scanned);
    assert!(
        without > 5 * with_index,
        "{without} steps scanned, {with_index} indexed"
    );
}

/// 200 documents of type `i`, each with 50 elements in `p`, and `outer`
/// documents of type `o` whose `ref` names the sixth and whose `flag` is
/// false: the shapes where a plan could evaluate what `&&` skips.
fn skipped(outers: usize) -> MemorySource {
    let inner = |i: usize| {
        let p: Vec<_> = (0..50).map(|v| json!({"v": v})).collect();
        json!({"_id": format!("i{i}"), "_type": "i", "p": p})
    };
    let outer = |o: usize| json!({"_id": format!("o{o}"), "_type": "o", "ref": "i5", "flag": false, "k": 49});
    MemorySource::new(
        (0..200)
            .map(inner)
            .chain((0..outers).map(outer))
            .map(Value::from)
            .collect(),
    )
}

/// Runs `query` with the index under exactly the steps it takes without:
/// the index never makes a query fail a limit the scan passes
/// (`eval::join`, "Cost").
fn passes_within_the_scans_steps(query: &str, source: &MemorySource) {
    let (scanned, steps) = run(query, (Sharing::On, Indexing::Off), source);
    let parsed = parse_with(query, &ParseOptions::default()).unwrap_or_else(|e| panic!("{e}"));
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.limits.max_steps = steps;
    let indexed = crate::evaluate(&parsed, source, &cx)
        .unwrap_or_else(|e| panic!("{query}: {e} within the scan's {steps} steps"));
    assert_eq!(indexed, scanned);
}

#[test]
fn a_conjunct_after_a_term_is_not_evaluated_where_the_term_is_false() {
    passes_within_the_scans_steps(
        "*[_type == 'o']{'x': *[_id == ^.ref && p[v == 49][0].v == 49]._id}",
        &skipped(1),
    );
}

#[test]
fn a_conjunct_after_a_false_one_is_not_evaluated() {
    passes_within_the_scans_steps(
        "*[_type == 'o']{'x': *[^.ref == 'nope' && p[v == 49][0].v == 49]._id}",
        &skipped(1),
    );
}

#[test]
fn a_term_after_a_false_conjunct_is_not_indexed() {
    passes_within_the_scans_steps(
        "*[_type == 'o']{'x': *[^.flag == true && p[v == 49][0].v == ^.k]._id}",
        &skipped(3),
    );
}

#[test]
fn an_index_the_credit_cannot_pay_for_is_not_recorded() {
    // Nothing outside the domain and 200 entries per document: recording
    // the index would cost more than the second evaluation saves.
    let inner = |i: usize| {
        let p: Vec<_> = (0..200).map(|v| json!({"v": v})).collect();
        json!({"_id": format!("i{i}"), "_type": "i", "p": p})
    };
    let outer = |o: usize| json!({"_id": format!("o{o}"), "_type": "o", "k": 199});
    let source = MemorySource::new(
        (0..8)
            .map(inner)
            .chain((0..2).map(outer))
            .map(Value::from)
            .collect(),
    );
    let query = "*[_type=='o']{'x': *[_type=='i' && ^.k in p[].v]._id}";
    let on = (Sharing::On, Indexing::On);
    let (_, _, slots) = slots_after(query, on, Limits::DEFAULT.query, &source, 1);
    assert!(matches!(slots[0].domain.built, Built::Ready(_)));
    assert!(matches!(slots[0].index.built, Built::Unbuilt));
    assert!(slots[0].index_cost > slots[0].credit);
    passes_within_the_scans_steps(query, &source);
}

#[test]
fn an_index_in_use_passes_within_the_scans_steps() {
    // Domain, term index and lookups all at work (`later_evaluations_…`).
    passes_within_the_scans_steps(JOIN, &cast(20, 2_000));
    passes_within_the_scans_steps(
        "*[_type == 'person'][0...50]{'movies': *[_type == 'movie' && references(^._id)]._id}",
        &cast(200, 2_000),
    );
}

mod memory;
