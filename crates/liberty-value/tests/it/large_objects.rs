//! Objects with more than 32 keys: hash-indexed lookups, edits that keep
//! the index right, equality and key order.

use liberty_value::{Object, Str, Value};

fn large(n: usize) -> Object {
    (0..n)
        .map(|i| {
            (
                Str::from(format!("key{i:04}")),
                Value::from(format!("v{i}")),
            )
        })
        .collect()
}

fn text(object: &Object, key: &str) -> Option<String> {
    object.get(key).and_then(Value::as_str).map(str::to_owned)
}

#[test]
fn finds_every_key_of_a_large_object() {
    let object = large(5_000);
    for i in (0..5_000).step_by(97) {
        assert_eq!(text(&object, &format!("key{i:04}")), Some(format!("v{i}")));
    }
    assert!(object.get("missing").is_none());
}

#[test]
fn keeps_lookups_right_through_inserts_and_removals() {
    let mut object = large(100);
    let old = object.insert("key0050", Value::from("new"));
    assert_eq!(old.as_ref().and_then(Value::as_str), Some("v50"));
    assert_eq!(text(&object, "key0050"), Some("new".to_owned()));
    assert!(object.insert("added", Value::Bool(true)).is_none());
    assert_eq!(object.position("added"), Some(100));
    assert!(object.shift_remove("key0000").is_some());
    assert_eq!(object.position("added"), Some(99));
    assert_eq!(object.position("key0001"), Some(0));
    assert!(object.shift_remove("key0000").is_none());
    assert_eq!(object.len(), 100);
}

#[test]
fn leaves_the_original_alone_when_a_clone_is_edited() {
    let original = large(100);
    let mut edited = original.clone();
    *edited.get_mut("key0007").unwrap() = Value::Null;
    edited.insert("added", Value::Null);
    assert_eq!(text(&original, "key0007"), Some("v7".to_owned()));
    assert!(original.get("added").is_none());
    assert_eq!(original.len(), 100);
}

#[test]
fn compares_large_objects_regardless_of_key_order() {
    let forward = Value::Object(large(200));
    let backward: Object = large(200)
        .iter()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    assert!(forward.same_as(&Value::Object(backward)));
    let mut changed = large(200);
    changed.insert("key0199", Value::Null);
    assert!(!forward.same_as(&Value::Object(changed)));
}

#[test]
fn orders_large_object_keys_in_utf16_order() {
    let object: Object = ["b", "\u{E000}", "a", "\u{1F680}"]
        .into_iter()
        .chain((0..40).map(|_| "x"))
        .enumerate()
        .map(|(i, k)| (Str::from(format!("{k}{i:02}")), Value::Null))
        .collect();
    let keys: Vec<&str> = object
        .keys_utf16_order()
        .filter_map(|i| object.get_index(i).map(|(k, _)| k.as_str()))
        .collect();
    assert_eq!(keys.len(), 44);
    assert_eq!(&keys[..2], ["a02", "b00"]);
    assert_eq!(&keys[42..], ["\u{1F680}03", "\u{E000}01"]);
}
