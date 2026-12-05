//! Generated joins evaluate the same with the index (`eval::join`,
//! `Indexing`) as without: the generated queries of
//! `sharing.rs`, whose predicates mix the join terms below with
//! everything else, on documents with the shapes an index must not get
//! wrong.
//!
//! Under tight limits the index may only help: whenever the run without it
//! passes a limit set to exactly what that run needs, the run with it
//! passes with the same result (`eval::join`, "Cost").

use liberty_core::Limits;
use liberty_groq::{Indexing, MemorySource, Sharing, Value};
use proptest::prelude::*;
use serde_json::json;

use super::sharing::{outcome, query, source};
use super::tight::{PAIRS, Tight, passes_where_naive_passes, passes_within};

/// The documents of the join property: `sharing::source`'s, and the shapes an
/// index must not get wrong: a duplicate `_id`, a missing and a null
/// `_type`, numbers next to strings with the same text, null and missing
/// attributes, reference arrays and weak references, string arrays with
/// mixed elements, a string where an array is expected. Nine documents of
/// type `a`, so their domain is large enough for a term index
/// (`INDEX_FROM`); their `p`, `tags` and `r` arrays hold `extra` more
/// elements each. With many, recording an index takes more entries than
/// the few documents outside the domain save, and with only two outer `b`
/// documents no later evaluation makes up for it, so the credit runs out
/// (`eval::join`, "Cost"). The other documents are of type `c`.
pub(crate) fn join_source(extra: usize) -> MemorySource {
    let long = |first: serde_json::Value, rest: &dyn Fn(usize) -> serde_json::Value| {
        std::iter::once(first)
            .chain((0..extra).map(rest))
            .collect::<Vec<_>>()
    };
    let mut documents: Vec<Value> = source().documents().to_vec();
    documents.extend(
        [
            json!({"_id": "a1", "_type": "c", "n": "1", "tags": ["a2", "b1"]}),
            json!({"_id": "c1", "_type": null, "n": null, "tags": ["a1", 1, null],
                   "r": [{"_ref": "a1"}, {"_ref": "b2"}], "title": "a1"}),
            json!({"_id": "c2", "n": 2.0, "tags": "a2", "title": "a"}),
            json!({"_id": "d1", "_type": "a", "r": {"_ref": "c1", "_weak": true},
                   "p": [{"v": "1"}, {"v": null}], "tags": []}),
        ]
        .into_iter()
        .chain((3..9).flat_map(|i| {
            [
                json!({"_id": format!("a{i}"), "_type": "a", "n": i % 3,
                       "p": long(json!({"v": i % 2}), &|j| json!({"v": 100 + j})),
                       "r": {"_ref": format!("b{}", i % 3)},
                       "tags": long(json!(format!("b{i}")), &|j| json!(format!("t{j}"))),
                       "title": format!("a{}", i % 4)}),
                json!({"_id": format!("b{i}"), "_type": "c", "n": i % 4,
                       "r": long(json!({"_ref": format!("a{i}")}), &|j| json!({"_ref": format!("x{j}")}))
                           .into_iter().chain([json!({"_ref": "a1"})]).collect::<Vec<_>>()}),
            ]
        }))
        .map(Value::from),
    );
    MemorySource::new(documents)
}

/// Extra array elements of the documents a [`join_query`] runs on: enough
/// that recording its index outspends what the slot saved (checked by
/// disabling the credit checks: the property then fails).
const TIGHT_EXTRA: usize = 40;

/// A join over the long arrays of [`join_source`]: per outer `b` document
/// (two of them), the `a` documents a generated join term holds for.
fn join_query() -> BoxedStrategy<String> {
    key_term()
        .prop_map(|term| {
            format!("*[_type == 'b'] | order(_id) {{'x': *[_type == 'a' && {term}]._id}}")
        })
        .boxed()
}

/// A query of the tight-limit property and the extra array elements of
/// the documents it runs on: a generated query on the plain documents, or
/// a [`join_query`] on the long ones.
fn tight_query() -> BoxedStrategy<(String, usize)> {
    prop_oneof![
        query().prop_map(|query| (query, 0)),
        join_query().prop_map(|query| (query, TIGHT_EXTRA)),
    ]
    .boxed()
}

/// A term on `_type`, `_id` or `references()` with a key that reads no
/// `@`: what the index looks up, with keys of every type (a missing
/// attribute, an array, numbers, `^` paths through arrays).
pub(crate) fn key_term() -> BoxedStrategy<String> {
    let key = prop_oneof![
        Just("'a'".to_owned()),
        Just("'b1'".to_owned()),
        Just("^._id".to_owned()),
        Just("^._type".to_owned()),
        Just("^.r._ref".to_owned()),
        Just("^.missing".to_owned()),
        Just("^.n".to_owned()),
        Just("$p".to_owned()),
        Just("null".to_owned()),
        Just("^.tags".to_owned()),
    ];
    let keys = prop_oneof![
        Just("[^._id, 'a2']".to_owned()),
        Just("^.p[].v".to_owned()),
        Just("[^.r._ref, null, 1]".to_owned()),
        Just("[]".to_owned()),
        Just("^._id".to_owned()),
        Just("*[_type == 'b']._id".to_owned()),
        Just("path('a*')".to_owned()),
    ];
    let value = prop_oneof![
        Just("_id".to_owned()),
        Just("_type".to_owned()),
        Just("n".to_owned()),
        Just("r._ref".to_owned()),
        Just("title + '1'".to_owned()),
        Just("p[0].v".to_owned()),
    ];
    let values = prop_oneof![
        Just("tags".to_owned()),
        Just("tags[]".to_owned()),
        Just("r[]._ref".to_owned()),
        Just("p[].v".to_owned()),
    ];
    prop_oneof![
        key.clone().prop_map(|k| format!("_type == {k}")),
        key.clone().prop_map(|k| format!("{k} == _id")),
        keys.clone().prop_map(|k| format!("_id in {k}")),
        keys.clone().prop_map(|k| format!("references({k})")),
        key.clone().prop_map(|k| format!("references({k}, 'a1')")),
        (value.clone(), key.clone()).prop_map(|(v, k)| format!("{v} == {k}")),
        (value, keys).prop_map(|(v, k)| format!("{v} in {k}")),
        (key, values).prop_map(|(k, v)| format!("{k} in {v}")),
    ]
    .boxed()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    /// The index (`eval::join`) never changes a result or an error: with
    /// sharing on and off, and against the run with neither.
    #[test]
    fn indexing_never_changes_a_generated_result(query in query(), p in 0_i64..2) {
        let source = join_source(0);
        let plain = outcome(&query, (Sharing::Off, Indexing::Off), p, &source);
        for options in [(Sharing::On, Indexing::On), (Sharing::Off, Indexing::On)] {
            prop_assert_eq!(
                outcome(&query, options, p, &source),
                plain.clone(),
                "{} with $p = {} under {:?}", query, p, options
            );
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(600))]

    /// The index, alone or with sharing, never makes a query fail a limit
    /// the run without it passes, nor changes its result.
    #[test]
    fn indexing_never_fails_a_limit_the_scan_passes(
        (query, extra) in tight_query(),
        p in 0_i64..2,
        pair in proptest::sample::select(&PAIRS[..]),
    ) {
        passes_where_naive_passes(&query, extra, p, pair)?;
    }

    /// With a join allowance too small for the key sets, so that they are
    /// read through their cells or evaluated per document, the index still
    /// never makes a query fail the steps the run without it needs (audit
    /// row `groq/unheld-keys-outspend-cells`).
    #[test]
    fn unheld_keys_never_fail_the_scans_steps(
        (query, extra) in tight_query(),
        p in 0_i64..2,
        pair in proptest::sample::select(&PAIRS[..]),
        join in proptest::sample::select(&[0_u64, 256, 4_096][..]),
    ) {
        let mut base = Limits::DEFAULT.query;
        base.memory.join = join;
        passes_within(&query, (extra, p), pair, base, &[Tight::Steps])?;
    }
}
