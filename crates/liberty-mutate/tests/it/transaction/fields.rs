//! Server-managed fields and generated array keys.

use super::build::{create, doc, patch, writes};
use super::memory::{Memory, NOW_TEXT, Sequence, Settings, plan, plan_with, txn};
use liberty_mutate::ArrayKeys;
use serde_json::json;

/// `_rev` is the transaction, `_createdAt` is kept, `_updatedAt` is the
/// transaction time; client values count only on create.
#[test]
fn system_fields_rev_created_updated() {
    let mut memory = Memory::with(&[doc("a", "t")]);
    let client = json!({"_id": "b", "_type": "t", "_rev": "mine", "_createdAt": "2001-01-01T00:00:00Z", "_updatedAt": "2002-01-01T00:00:00Z"});
    let forged = json!({"_rev": "x", "_createdAt": "x", "_updatedAt": "x", "_id": "x"});
    let mutations = [create(&client), patch(json!({"id": "a", "set": forged}))];
    let plan = plan(&mutations, &mut memory).unwrap();
    let after: Vec<_> = writes(&plan).into_iter().map(|(_, a)| a.unwrap()).collect();
    let fields = |doc: &serde_json::Value| {
        ["_id", "_rev", "_createdAt", "_updatedAt"].map(|k| doc[k].clone())
    };
    assert_eq!(
        fields(&after[1]),
        [
            json!("a"),
            json!("t1"),
            json!("2020-01-01T00:00:00Z"),
            json!(NOW_TEXT)
        ]
    );
    assert_eq!(
        fields(&after[0]),
        [
            json!("b"),
            json!("t1"),
            json!("2001-01-01T00:00:00Z"),
            json!("2002-01-01T00:00:00Z")
        ]
    );
}

#[test]
fn auto_generate_array_keys_only_keyless_objects() {
    let mut memory = Memory::default();
    let body = json!({"_id": "a", "_type": "t", "items": [{"_key": "k"}, {"n": 1}, "text", [{"deep": true}]], "obj": {"x": 1}});
    let settings = Settings {
        array_keys: ArrayKeys::Generate,
        ..Settings::default()
    };
    let mutations = [create(&body)];
    let plan = plan_with(
        &mutations,
        &mut memory,
        &txn("t1"),
        settings,
        &mut Sequence::default(),
    )
    .unwrap();
    let after = writes(&plan).pop().unwrap().1.unwrap();
    assert_eq!(
        after["items"],
        json!([{"_key": "k"}, {"n": 1, "_key": "key1"}, "text", [{"deep": true, "_key": "key2"}]])
    );
    assert_eq!(after["obj"], json!({"x": 1}));
    let mutations = [create(
        &json!({"_id": "b", "_type": "t", "items": [{"n": 1}]}),
    )];
    let as_sent = self::plan(&mutations, &mut memory).unwrap();
    assert_eq!(
        writes(&as_sent).pop().unwrap().1.unwrap()["items"],
        json!([{"n": 1}])
    );
}
