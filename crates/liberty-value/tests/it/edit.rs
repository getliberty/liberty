//! Path copying: an edit copies the containers on its path and shares the
//! rest with the original, which stays unchanged.

use liberty_value::Value;

const DOC: &str = r#"{
    "_id": "article-1",
    "title": "Old",
    "seo": {"title": "s"},
    "body": [
        {"_key": "b0", "children": [{"_key": "s0", "text": "zero"}]},
        {"_key": "b1", "children": [{"_key": "s1", "text": "one"}]}
    ]
}"#;

fn block_text(doc: &Value, block: usize) -> Option<&str> {
    let block = doc.get("body")?.as_array()?.get(block)?;
    block
        .get("children")?
        .as_array()?
        .get(0)?
        .get("text")?
        .as_str()
}

#[test]
fn copies_only_the_edited_path() {
    let original = crate::parse(DOC);
    let mut edited = original.clone();
    let body = edited
        .get_mut("body")
        .and_then(Value::as_array_mut)
        .unwrap();
    let span = body
        .get_mut(1)
        .and_then(|block| block.get_mut("children"))
        .and_then(Value::as_array_mut)
        .and_then(|children| children.get_mut(0))
        .unwrap();
    *span.get_mut("text").unwrap() = Value::from("edited");

    assert_eq!(block_text(&original, 1), Some("one"));
    assert_eq!(block_text(&edited, 1), Some("edited"));
    // Untouched subtrees are the same storage, not copies.
    assert!(
        original
            .get("seo")
            .unwrap()
            .ptr_eq(edited.get("seo").unwrap())
    );
    let block = |doc: &Value, i| doc.get("body").unwrap().as_array().unwrap().get(i).cloned();
    assert!(
        block(&original, 0)
            .unwrap()
            .ptr_eq(&block(&edited, 0).unwrap())
    );
    assert!(
        !block(&original, 1)
            .unwrap()
            .ptr_eq(&block(&edited, 1).unwrap())
    );
    assert!(!original.same_as(&edited));
}

#[test]
fn edits_a_value_owned_alone_without_copying() {
    let mut doc = crate::parse(DOC);
    let snapshot = doc.clone();
    // A second handle exists, so this edit copies the root and `seo` …
    *doc.get_mut("seo").unwrap().get_mut("title").unwrap() = Value::from("t");
    assert_eq!(
        snapshot
            .get("seo")
            .unwrap()
            .get("title")
            .and_then(Value::as_str),
        Some("s")
    );
    // … and once `doc` owns its copies alone, the next edit is in place.
    drop(snapshot);
    let before = std::ptr::from_ref(doc.get("seo").unwrap().get("title").unwrap());
    *doc.get_mut("seo").unwrap().get_mut("title").unwrap() = Value::from("u");
    let after = std::ptr::from_ref(doc.get("seo").unwrap().get("title").unwrap());
    assert_eq!(before, after);
}

#[test]
fn clones_compare_equal_by_pointer() {
    let doc = crate::parse(DOC);
    let copy = doc.clone();
    assert!(doc.ptr_eq(&copy));
    assert!(doc.same_as(&copy));
    assert!(!Value::Null.ptr_eq(&Value::Null));
}
