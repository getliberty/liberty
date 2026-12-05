//! Order and atomicity: mutations apply in order, each seeing the ones
//! before; one write per document; the mutations slice (delete by query,
//! create then delete, patch set + inc).

use super::build::{
    create, create_if_not_exists, delete, delete_query, doc, mutation_error, patch, results, rev,
    writes,
};
use super::memory::{Memory, NOW_TEXT, Sequence, Settings, plan, plan_with, txn};
use crate::fixtures;
use liberty_mutate::{MutationErrorKind, Operation};
use serde_json::json;

/// The e2e teardown: `client.delete({query: '*[_id in $ids]', params})`,
/// drafts included.
#[test]
fn delete_by_query_deletes_every_selected_document() {
    let mut memory = Memory::with(&[
        doc("a", "t"),
        doc("drafts.a", "t"),
        doc("b", "t"),
        doc("c", "t"),
    ]);
    let teardown = delete_query(
        "*[_id in $ids]",
        &json!({"ids": ["a", "drafts.a", "b", "missing"]}),
    );
    let mutations = [teardown];
    let plan = plan(&mutations, &mut memory).unwrap();
    let deleted = vec![
        ("a".to_owned(), None),
        ("b".to_owned(), None),
        ("drafts.a".to_owned(), None),
    ];
    assert_eq!(writes(&plan), deleted);
    assert!(
        plan.writes()
            .all(|w| w.before.is_some_and(|b| b.rev == rev("r0")))
    );
    assert_eq!(
        results(&plan),
        ["a", "b", "drafts.a"].map(|id| (id.to_owned(), Operation::Delete))
    );
}

#[test]
fn delete_by_query_caps_at_limit() {
    let docs: Vec<_> = (0..5).map(|i| doc(&format!("d{i}"), "t")).collect();
    let mut memory = Memory::with(&docs);
    let settings = Settings {
        max_selected: 3,
        ..Settings::default()
    };
    let mutation = delete_query("*[_type == $type]", &json!({"type": "t"}));
    let mutations = [mutation];
    let plan = plan_with(
        &mutations,
        &mut memory,
        &txn("t1"),
        settings,
        &mut Sequence::default(),
    )
    .unwrap();
    let ids: Vec<_> = writes(&plan).into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, ["d0", "d1", "d2"]);
}

/// A teardown whose query matches nothing, or whose id list is empty,
/// succeeds with no writes and no results.
#[test]
fn delete_by_query_selecting_nothing_succeeds() {
    let mut memory = Memory::with(&[doc("a", "t")]);
    let mutations = [
        delete_query("*[_id in $ids]", &json!({"ids": ["missing"]})),
        delete_query("*[_id in $ids]", &json!({"ids": []})),
    ];
    let plan = plan(&mutations, &mut memory).unwrap();
    assert_eq!(writes(&plan), []);
    assert_eq!(results(&plan), []);
}

/// `client.create()` reads `results[0].document`: the written document,
/// with its `_id` and `_rev` = the transaction id.
#[test]
fn create_result_carries_the_written_document() {
    let mut memory = Memory::default();
    let mutations = [create(&json!({"_id": "x", "_type": "t"}))];
    let plan = plan(&mutations, &mut memory).unwrap();
    let result = plan.results().next().unwrap();
    let document = result.document.map(fixtures::json).unwrap();
    assert_eq!(
        (result.id.to_string(), result.operation),
        ("x".to_owned(), Operation::Create)
    );
    assert_eq!(
        (&document["_id"], &document["_rev"]),
        (&json!("x"), &json!("t1"))
    );
}

/// `@sanity/client` integration "`create()` and `delete()` round-trip": two
/// transactions, the second deleting at the revision the first wrote.
#[test]
fn create_then_delete_by_id() {
    let mut memory = Memory::default();
    let mutations = [create(&json!({"_id": "x", "_type": "t", "title": "Hi"}))];
    let created = plan_with(
        &mutations,
        &mut memory,
        &txn("t1"),
        Settings::default(),
        &mut Sequence::default(),
    )
    .unwrap();
    assert_eq!(results(&created), [("x".to_owned(), Operation::Create)]);
    memory.commit(&created, &txn("t1"));
    assert_eq!(
        memory.json()["x"],
        json!({"_id": "x", "_type": "t", "title": "Hi", "_createdAt": NOW_TEXT, "_updatedAt": NOW_TEXT, "_rev": "t1"})
    );

    let mutations = [delete("x", Some("t1"))];
    let deleted = plan(&mutations, &mut memory).unwrap();
    assert_eq!(writes(&deleted), [("x".to_owned(), None)]);
    assert_eq!(
        deleted
            .writes()
            .next()
            .and_then(|w| w.before)
            .map(|b| &b.rev),
        Some(&rev("t1"))
    );
    assert_eq!(results(&deleted), [("x".to_owned(), Operation::Delete)]);
}

/// `@sanity/client` integration "`transaction().patch()` set + inc".
#[test]
fn patch_set_and_inc() {
    let mut memory = Memory::with(&[json!({"_id": "p", "_type": "t", "_rev": "r0", "count": 1})]);
    let mutation = patch(json!({"id": "p", "set": {"title": "Set"}, "inc": {"count": 2}}));
    let mutations = [mutation];
    let plan = plan(&mutations, &mut memory).unwrap();
    let after = json!({"_id": "p", "_type": "t", "_rev": "t1", "count": 3, "title": "Set", "_createdAt": NOW_TEXT, "_updatedAt": NOW_TEXT});
    assert_eq!(writes(&plan), [("p".to_owned(), Some(after))]);
    assert_eq!(results(&plan), [("p".to_owned(), Operation::Update)]);
    let (index, id, kind) = mutation_error(plan_with(
        &[patch(json!({"id": "p", "set": {"a b": 1}}))],
        &mut memory,
        &txn("t2"),
        Settings::default(),
        &mut Sequence::default(),
    ));
    assert_eq!((index, id.as_str()), (0, "p"));
    assert!(matches!(kind, MutationErrorKind::Patch(_)), "{kind:?}");
}

#[test]
fn mutations_apply_in_order_and_see_earlier_results() {
    let mut memory = Memory::default();
    let mutations = [
        create(&json!({"_id": "x", "_type": "t", "count": 1})),
        patch(json!({"id": "x", "inc": {"count": 1}})),
        create_if_not_exists(&json!({"_id": "x", "_type": "t", "count": 100})),
        patch(json!({"id": "x", "set": {"seen": true}})),
    ];
    let plan = plan(&mutations, &mut memory).unwrap();
    let ops = [
        Operation::Create,
        Operation::Update,
        Operation::None,
        Operation::Update,
    ];
    assert_eq!(results(&plan), ops.map(|op| ("x".to_owned(), op)));
    let (_, after) = writes(&plan).pop().unwrap();
    let after = after.unwrap();
    assert_eq!((&after["count"], &after["seen"]), (&json!(2), &json!(true)));
}

/// Every document is read once and written once with its final state; one
/// created and deleted again is not written at all.
#[test]
fn one_write_per_document_even_when_touched_twice() {
    let mut memory = Memory::with(&[doc("a", "t")]);
    let mutations = [
        patch(json!({"id": "a", "set": {"n": 1}})),
        patch(json!({"id": "a", "inc": {"n": 1}})),
        create(&json!({"_id": "tmp", "_type": "t"})),
        delete("tmp", None),
    ];
    let plan = plan(&mutations, &mut memory).unwrap();
    assert_eq!(memory.reads, 2);
    let written = writes(&plan);
    assert_eq!(written.len(), 1);
    assert_eq!(
        written[0].1.as_ref().map(|a| a["n"].clone()),
        Some(json!(2))
    );
    assert_eq!(results(&plan).len(), 4);
}
