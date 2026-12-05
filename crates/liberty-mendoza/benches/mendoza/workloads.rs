//! Deterministic benchmark workloads: realistic Sanity documents and the
//! edits Studio makes to them. The bench binary also writes them out
//! (`WORKLOADS_OUT`) for the Go and mendoza-js benchmarks.
//!
//! `right` is an edited version of `left` made by path copying, as a store
//! holds consecutive revisions: it shares every untouched subtree with
//! `left`. `right_parsed` is the same document parsed on its own (no
//! sharing), as the Go and JS benchmarks read it.

use liberty_value::{Str, Value};
use serde_json::json;

/// A named left/right document pair.
pub(crate) struct Workload {
    pub(crate) name: &'static str,
    pub(crate) left: Value,
    pub(crate) right: Value,
    pub(crate) right_parsed: Value,
}

pub(crate) fn all() -> Vec<Workload> {
    vec![small_document(), portable_text_1k(), keyed_array_10k()]
}

fn doc(json: &serde_json::Value) -> Value {
    // The workloads are built here, shallow and finite: they convert.
    Value::try_from(json).unwrap_or_else(|e| panic!("workload converts: {e}"))
}

fn workload(name: &'static str, left: Value, edit: impl FnOnce(&mut Value)) -> Workload {
    let mut right = left.clone();
    edit(&mut right);
    let right_parsed: Value = right
        .to_json_string()
        .parse()
        .unwrap_or_else(|e| panic!("workload parses: {e}"));
    Workload {
        name,
        left,
        right,
        right_parsed,
    }
}

/// The value at `path` (field names and element indices), path-copied.
fn at<'v>(value: &'v mut Value, path: &[&str]) -> &'v mut Value {
    path.iter().fold(value, |node, step| {
        let next = match node {
            Value::Object(object) => object.get_mut(step),
            Value::Array(items) => step.parse().ok().and_then(|i: usize| items.get_mut(i)),
            _ => None,
        };
        next.unwrap_or_else(|| panic!("workload path step {step}"))
    })
}

fn span(block: usize, i: usize) -> serde_json::Value {
    json!({
        "_key": format!("s{block}x{i}"),
        "_type": "span",
        "marks": if i == 1 { json!(["strong"]) } else { json!([]) },
        "text": format!("Paragraph {block}, sentence {i}: the quick brown fox jumps over the lazy dog."),
    })
}

fn block(i: usize) -> serde_json::Value {
    json!({
        "_key": format!("b{i}"),
        "_type": "block",
        "style": if i.is_multiple_of(10) { "h2" } else { "normal" },
        "markDefs": [],
        "children": [span(i, 0), span(i, 1), span(i, 2)],
    })
}

fn cast_member(i: usize) -> serde_json::Value {
    json!({
        "_key": format!("k{i:05}"),
        "_type": "castMember",
        "characterName": format!("Character {i}"),
        "person": {"_ref": format!("person_{}", i % 97), "_type": "reference"},
    })
}

fn movie(cast: usize, blocks: usize) -> Value {
    doc(&json!({
        "_id": "movie_10681",
        "_type": "movie",
        "_rev": "kz3Pn7Ylm8iQ8LwXYoM0aH",
        "_createdAt": "2026-01-01T00:00:00Z",
        "_updatedAt": "2026-06-01T12:00:00Z",
        "title": "WALL-E",
        "slug": {"_type": "slug", "current": "wall-e"},
        "releaseDate": "2008-06-22",
        "popularity": 12.5,
        "poster": {"_type": "image", "asset": {"_ref": "image-abc-780x1170-jpg", "_type": "reference"}},
        "castMembers": (0..cast).map(cast_member).collect::<Vec<_>>(),
        "overview": (0..blocks).map(block).collect::<Vec<_>>(),
    }))
}

/// A typical document: a title edit and one cast member renamed.
fn small_document() -> Workload {
    workload("small", movie(5, 3), |right| {
        *at(right, &["title"]) = Value::from("WALL·E");
        *at(right, &["castMembers", "2", "characterName"]) = Value::from("EVE");
    })
}

/// 1000 Portable Text blocks; one span in the middle gets a word inserted.
fn portable_text_1k() -> Workload {
    workload("pt_1k_span_edit", movie(0, 1000), |right| {
        let text = at(right, &["overview", "500", "children", "1", "text"]);
        let edited = text.as_str().map(|t| t.replace("brown", "very brown"));
        *text = Value::from(Str::from(edited.unwrap_or_else(|| panic!("span text"))));
    })
}

/// 10,000 keyed objects; one inserted in the middle, one moved.
fn keyed_array_10k() -> Workload {
    let left = doc(
        &json!({"_id": "list", "_type": "list", "items": (0..10_000).map(cast_member).collect::<Vec<_>>()}),
    );
    workload("keyed_10k_insert_move", left, |right| {
        let Some(items) = at(right, &["items"]).as_array_mut() else {
            panic!("items is an array")
        };
        let inserted = items.insert(5_000, doc(&cast_member(99_999)));
        let moved = items.remove(100).unwrap_or_else(|| panic!("element 100"));
        let moved_in = items.insert(9_000, moved);
        inserted
            .and(moved_in)
            .unwrap_or_else(|e| panic!("in range: {e}"));
    })
}
