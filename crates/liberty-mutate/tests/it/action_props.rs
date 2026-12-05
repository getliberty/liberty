//! Invariants of document actions over random documents and random
//! action sequences on one document family.

use liberty_mutate::{Action, DeleteHistory, IfExists, VersionAction, VersionCreate};
use proptest::prelude::*;
use serde_json::{Value, json};

use crate::actions::lake::{Lake, delete, document, edit, id, publish, rev, unpublish, written};
use crate::transaction::memory::NOW_TEXT;

const IDS: [&str; 4] = ["a", "drafts.a", "versions.r1.a", "versions.r2.a"];
const TARGETS: [&str; 3] = ["drafts.a", "versions.r1.a", "versions.r2.a"];

fn scalar() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        (-3i64..3).prop_map(Value::from),
        "[a-z]{0,3}".prop_map(Value::from),
    ]
}

fn content() -> impl Strategy<Value = Value> {
    let nested = scalar().prop_recursive(3, 12, 3, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..3).prop_map(Value::from),
            prop::collection::btree_map("[a-z]{1,2}", inner, 0..3)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    });
    prop::collection::btree_map("[a-z]{1,3}", nested, 0..4)
        .prop_map(|map| Value::Object(map.into_iter().collect()))
}

fn body(id: &str, content: &Value) -> Value {
    let mut body = json!({"_id": id, "_type": "t"});
    if let (Some(body), Some(content)) = (body.as_object_mut(), content.as_object()) {
        body.extend(content.clone());
    }
    body
}

fn target() -> impl Strategy<Value = &'static str> {
    prop::sample::select(&TARGETS[..])
}

/// Actions that never delete a whole draft or family by design.
fn keeping_action() -> impl Strategy<Value = Action> {
    prop_oneof![
        (target(), 0i64..3).prop_map(|(t, n)| edit(t, &json!({"set": {"n": n}}))),
        (
            target(),
            prop::option::of(prop::sample::select(&["r0", "other"][..]))
        )
            .prop_map(|(source, expected)| Action::Publish {
                source: id(source),
                published: id("a"),
                if_source_revision: None,
                if_published_revision: expected.map(rev),
            }),
        Just(unpublish("drafts.a")),
        (target(), any::<bool>()).prop_map(|(t, fail)| Action::Create {
            published: id("a"),
            document: document(&json!({"_id": t, "_type": "t", "new": true})),
            if_exists: if fail {
                IfExists::Fail
            } else {
                IfExists::Ignore
            },
        }),
        target().prop_map(|t| Action::ReplaceDraft {
            published: id("a"),
            document: document(&json!({"_id": t, "_type": "t", "whole": true})),
        }),
        (prop::sample::select(&IDS[..]), target()).prop_map(|(base, version)| {
            Action::Version(VersionAction::Create(VersionCreate::Copy {
                published: id("a"),
                base: id(base),
                version: id(version),
                if_base_revision: None,
            }))
        }),
        Just(Action::Version(VersionAction::Unpublish {
            version: id("versions.r1.a"),
            published: id("a")
        })),
    ]
}

fn any_action() -> impl Strategy<Value = Action> {
    prop_oneof![
        4 => keeping_action(),
        1 => target().prop_map(|t| Action::Discard {
            target: id(t),
            history: DeleteHistory::Keep,
            if_revision: None,
        }),
        1 => prop::sample::subsequence(&TARGETS[..], 0..=3).prop_map(|drafts| delete("a", &drafts)),
    ]
}

/// A random starting family: each id present or not.
fn family() -> impl Strategy<Value = Lake> {
    prop::collection::vec(prop::option::of(content()), IDS.len()).prop_map(|contents| {
        let docs: Vec<Value> = IDS
            .iter()
            .zip(&contents)
            .filter_map(|(id, content)| content.as_ref().map(|c| body(id, c)))
            .collect();
        Lake::new(&docs)
    })
}

/// Normalizes transaction-stamped `_system.base.rev` (`"txn*"`) when comparing
/// one batched request (`txn1`) against sequential requests (`txn1`, `txn2`,
/// …). Pre-existing revisions (`"r0"`) stay verbatim so reading a stale vs
/// updated base is still pinned.
fn normalize_base_revs(mut contents: Vec<(String, Value)>) -> Vec<(String, Value)> {
    for (_, doc) in &mut contents {
        if let Some(base) = doc
            .get_mut("_system")
            .and_then(Value::as_object_mut)
            .and_then(|system| system.get_mut("base"))
            .and_then(Value::as_object_mut)
            && let Some(rev) = base.get_mut("rev")
            && rev.as_str().is_some_and(|s| s.starts_with("txn"))
        {
            *rev = json!("<txn>");
        }
    }
    contents
}

proptest! {
    #[test]
    fn publish_then_unpublish_round_trips_content(
        draft in content(),
        published in prop::option::of(content()),
    ) {
        let mut docs = vec![body("drafts.a", &draft)];
        docs.extend(published.map(|p| body("a", &p)));
        let mut lake = Lake::new(&docs);
        lake.act(&[publish("drafts.a")]).unwrap();
        prop_assert_eq!(lake.doc("a"), Some(written(body("a", &draft))));
        lake.act(&[unpublish("drafts.a")]).unwrap();
        prop_assert_eq!(
            lake.contents(),
            vec![("drafts.a".to_owned(), written(body("drafts.a", &draft)))]
        );
    }

    /// A family that has a document keeps one through every action that
    /// is not a delete or discard, and a failed request changes nothing.
    #[test]
    fn a_family_never_vanishes_unless_deleted(
        start in family(),
        actions in prop::collection::vec(keeping_action(), 1..8),
    ) {
        let mut lake = start;
        for action in actions {
            let before = lake.contents();
            if lake.act(std::slice::from_ref(&action)).is_ok() {
                prop_assert!(before.is_empty() || !lake.ids().is_empty(), "{:?}", action);
            } else {
                prop_assert_eq!(lake.contents(), before);
            }
        }
    }

    /// One request of several actions ends where the same actions sent
    /// one request each end: each action sees the ones before it.
    #[test]
    fn a_batch_equals_its_actions_one_by_one(
        start in family(),
        actions in prop::collection::vec(any_action(), 1..6),
    ) {
        let mut batched = start.clone();
        if batched.act(&actions).is_ok() {
            let mut sequential = start;
            for action in &actions {
                prop_assert!(sequential.act(std::slice::from_ref(action)).is_ok(), "{:?}", action);
            }
            prop_assert_eq!(
                normalize_base_revs(batched.contents()),
                normalize_base_revs(sequential.contents()),
            );
            for id in batched.ids() {
                let rev = batched.rev(&id);
                if rev.as_deref() != Some("r0") {
                    prop_assert_eq!(rev.as_deref(), Some("txn1"), "{}", id);
                    prop_assert_eq!(batched.stamped(&id, "_updatedAt"), Some(json!(NOW_TEXT)), "{}", id);
                }
            }
        }
    }
}
