//! Unit tests for Portable Text UTF-16 inline anchor resolution and reference weakening.

use liberty_value::Value;

use super::super::*;

fn json(s: &str) -> Value {
    s.parse().unwrap()
}

#[test]
fn resolves_utf16_emoji_and_multiblock_anchor_with_weakened_refs() {
    // "Hi 👋 World": H(1) i(1) ' '(1) 👋(2 UTF-16 units) ' '(1) W(1) o(1) r(1) l(1) d(1)
    // "👋" is at UTF-16 offsets [3..5), "World" is at [6..11).
    let blocks = vec![
        json(
            r#"{
            "_type":"block","_key":"b1",
            "markDefs":[{"_key":"lk1","_type":"link","reference":{"_type":"reference","_ref":"target-1"}}],
            "children":[
                {"_type":"span","_key":"s1","text":"Hi 👋 "},
                {"_type":"span","_key":"s2","text":"World","marks":["lk1"]}
            ]
        }"#,
        ),
        json(
            r#"{
            "_type":"block","_key":"b2",
            "children":[{"_type":"span","_key":"s3","text":"Middle block"}]
        }"#,
        ),
        json(
            r#"{
            "_type":"block","_key":"b3",
            "children":[{"_type":"span","_key":"s4","text":"End café here"}]
        }"#,
        ),
    ];
    let anchor = PortableTextAnchor {
        start: AnchorPoint {
            key: "b1".into(),
            offset: 3, // right before 👋
        },
        end: AnchorPoint {
            key: "b3".into(),
            offset: 8, // right after "End café"
        },
        field_value: Some(blocks),
    };
    let resolved = resolve_portable_text_anchor(&anchor, "body", None).unwrap();
    let sel_values = resolved
        .selection
        .get("value")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(sel_values.len(), 3);
    assert_eq!(
        sel_values
            .get(0)
            .unwrap()
            .get("text")
            .and_then(Value::as_str),
        Some("Hi \u{F000}👋 World\u{F001}")
    );
    assert_eq!(
        sel_values
            .get(1)
            .unwrap()
            .get("text")
            .and_then(Value::as_str),
        Some("\u{F000}Middle block\u{F001}")
    );
    assert_eq!(
        sel_values
            .get(2)
            .unwrap()
            .get("text")
            .and_then(Value::as_str),
        Some("\u{F000}End café\u{F001} here")
    );

    // Snapshot weakens nested `_ref` in markDefs and slices spans cleanly.
    let snap = resolved.content_snapshot.as_array().unwrap();
    let b1_snap = snap.get(0).unwrap();
    let ref_obj = b1_snap
        .get("markDefs")
        .and_then(Value::as_array)
        .unwrap()
        .get(0)
        .unwrap()
        .get("reference")
        .unwrap();
    assert_eq!(ref_obj.get("_weak").and_then(Value::as_bool), Some(true));
    let b1_children = b1_snap.get("children").and_then(Value::as_array).unwrap();
    assert_eq!(
        b1_children
            .get(0)
            .unwrap()
            .get("text")
            .and_then(Value::as_str),
        Some("👋 ")
    );
    assert_eq!(
        b1_children
            .get(1)
            .unwrap()
            .get("text")
            .and_then(Value::as_str),
        Some("World")
    );
}

#[test]
fn rejects_surrogate_split_and_out_of_bounds_offsets() {
    let blocks = vec![json(
        r#"{"_type":"block","_key":"b1","children":[{"_type":"span","_key":"s1","text":"👋"}]}"#,
    )];
    // Offset 1 splits the 2-code-unit surrogate pair for 👋.
    let split = PortableTextAnchor {
        start: AnchorPoint {
            key: "b1".into(),
            offset: 1,
        },
        end: AnchorPoint {
            key: "b1".into(),
            offset: 2,
        },
        field_value: Some(blocks.clone()),
    };
    assert!(matches!(
        resolve_portable_text_anchor(&split, "body", None),
        Err(CommentError::InvalidAnchor(msg)) if msg.contains("surrogate")
    ));

    let oob = PortableTextAnchor {
        start: AnchorPoint {
            key: "b1".into(),
            offset: 0,
        },
        end: AnchorPoint {
            key: "b1".into(),
            offset: 99,
        },
        field_value: Some(blocks),
    };
    assert!(matches!(
        resolve_portable_text_anchor(&oob, "body", None),
        Err(CommentError::InvalidAnchor(msg)) if msg.contains("out of bounds")
    ));
}

#[test]
fn resolves_anchor_from_live_source_document_path() {
    let source_doc = json(
        r#"{
            "_id":"drafts.doc-1",
            "_type":"article",
            "body":[{"_type":"block","_key":"b1","children":[{"_type":"span","_key":"s1","text":"Hello World again"}]}]
        }"#,
    );
    let anchor = PortableTextAnchor {
        start: AnchorPoint {
            key: "b1".into(),
            offset: 6,
        },
        end: AnchorPoint {
            key: "b1".into(),
            offset: 11,
        },
        field_value: None,
    };
    let resolved = resolve_portable_text_anchor(&anchor, "body", Some(&source_doc)).unwrap();
    let text = resolved
        .selection
        .get("value")
        .and_then(Value::as_array)
        .unwrap()
        .get(0)
        .unwrap()
        .get("text")
        .and_then(Value::as_str);
    assert_eq!(text, Some("Hello \u{F000}World\u{F001} again"));
}
