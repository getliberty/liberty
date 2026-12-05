//! Planning a transaction at once equals planning its mutations one by
//! one, each committed before the next is planned: the view behaves as
//! the store would between single-mutation transactions.

use std::mem::discriminant;

use liberty_mutate::{Mutation, Operation, TxnError, TxnPlan};
use proptest::prelude::*;
use serde_json::json;

use super::build::{
    create, create_if_not_exists, create_or_replace, delete, delete_query, patch, results,
};
use super::memory::{Memory, Sequence, Settings, UnsupportedQuery, plan_with, txn};

const IDS: [&str; 3] = ["a", "b", "drafts.a"];
const TYPES: [&str; 2] = ["t", "u"];

fn id() -> impl Strategy<Value = &'static str> {
    prop::sample::select(&IDS[..])
}

fn kind() -> impl Strategy<Value = &'static str> {
    prop::sample::select(&TYPES[..])
}

/// `ifRevisionID`: none, the stored revision, or the transaction's.
fn guard() -> impl Strategy<Value = Option<&'static str>> {
    prop::option::of(prop::sample::select(&["r0", "tx"][..]))
}

fn body() -> impl Strategy<Value = serde_json::Value> {
    (id(), kind(), 0..3_i32).prop_map(|(id, kind, n)| json!({"_id": id, "_type": kind, "n": n}))
}

fn mutation() -> impl Strategy<Value = Mutation> {
    prop_oneof![
        body().prop_map(|b| create(&b)),
        body().prop_map(|b| create_or_replace(&b)),
        body().prop_map(|b| create_if_not_exists(&b)),
        (id(), guard()).prop_map(|(id, guard)| delete(id, guard)),
        kind().prop_map(|kind| delete_query("*[_type == $type]", &json!({"type": kind}))),
        (id(), guard(), 0..3_i32).prop_map(|(id, guard, n)| {
            let mut raw = json!({"id": id, "set": {"m": n}, "inc": {"n": 1}});
            if let Some(rev) = guard {
                raw["ifRevisionID"] = json!(rev);
            }
            patch(raw)
        }),
        kind().prop_map(|kind| patch(
            json!({"query": "*[_type == $type]", "params": {"type": kind}, "inc": {"n": 10}})
        )),
    ]
}

fn stored() -> impl Strategy<Value = Memory> {
    prop::collection::vec(prop::option::of(kind()), IDS.len()).prop_map(|kinds| {
        let docs: Vec<_> = IDS
            .iter()
            .zip(kinds)
            .filter_map(|(id, kind)| Some(json!({"_id": id, "_type": kind?, "n": 0})))
            .collect();
        Memory::with(&docs)
    })
}

type Planned<'m> = Result<TxnPlan<'m>, TxnError<UnsupportedQuery>>;

fn plan_tx<'m>(mutations: &'m [Mutation], memory: &mut Memory) -> Planned<'m> {
    plan_with(
        mutations,
        memory,
        &txn("tx"),
        Settings::default(),
        &mut Sequence::default(),
    )
}

/// The failing mutation's index, document and kind, comparable across
/// runs.
fn failure(outcome: &Planned<'_>, offset: usize) -> Option<(usize, Option<String>, String)> {
    match outcome {
        Ok(_) => None,
        Err(TxnError::Mutation(error)) => {
            let kind = format!("{:?}", discriminant(&error.kind));
            Some((
                offset + error.index,
                error.id.as_ref().map(ToString::to_string),
                kind,
            ))
        }
        Err(TxnError::Source { error, .. }) => panic!("source failed: {error:?}"),
    }
}

proptest! {
    #[test]
    fn plan_equals_sequential_single_mutation_plans(
        start in stored(),
        mutations in prop::collection::vec(mutation(), 1..8),
    ) {
        let mut batch = start.clone();
        let planned = plan_tx(&mutations, &mut batch);

        let mut sequential = start;
        let mut sequential_results: Vec<(String, Operation)> = Vec::new();
        let mut sequential_failure = None;
        for (index, mutation) in mutations.iter().enumerate() {
            let single = plan_tx(std::slice::from_ref(mutation), &mut sequential);
            if let Some(failed) = failure(&single, index) {
                sequential_failure = Some(failed);
                break;
            }
            let single = single.unwrap();
            sequential_results.extend(results(&single));
            sequential.commit(&single, &txn("tx"));
        }

        prop_assert_eq!(failure(&planned, 0), sequential_failure.clone());
        if sequential_failure.is_none() {
            let planned = planned.unwrap();
            prop_assert_eq!(results(&planned), sequential_results);
            batch.commit(&planned, &txn("tx"));
            prop_assert_eq!(batch.json(), sequential.json());
        }
    }
}
