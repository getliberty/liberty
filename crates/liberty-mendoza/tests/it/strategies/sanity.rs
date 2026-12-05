//! Realistic Sanity documents and edits: keyed object arrays (unique
//! `_key`, `_type`), references, slugs and Portable Text (blocks, spans,
//! marks, `markDefs`), edited the way Studio edits them.

use proptest::prelude::*;
use serde_json::{Value, json};

use super::{Dice, number};

fn text() -> impl Strategy<Value = String> {
    "[a-zA-Z ,.é€\u{1F600}]{0,40}"
}

fn cast_member(key: usize, name: &str) -> Value {
    json!({
        "_key": format!("c{key}"),
        "_type": "castMember",
        "characterName": name,
        "person": {"_ref": format!("person_{}", key % 7), "_type": "reference"},
    })
}

fn block(key: usize, words: &[String], style: &str, link: bool) -> Value {
    let mut mark_defs = Vec::new();
    let mut children = Vec::new();
    if link {
        mark_defs.push(
            json!({"_key": format!("l{key}"), "_type": "link", "href": "https://example.com"}),
        );
    }
    for (i, word) in words.iter().enumerate() {
        let marks = match (i % 3, link) {
            (0, true) => json!([format!("l{key}")]),
            (1, _) => json!(["strong"]),
            _ => json!([]),
        };
        children.push(
            json!({"_key": format!("s{key}_{i}"), "_type": "span", "marks": marks, "text": word}),
        );
    }
    json!({"_key": format!("b{key}"), "_type": "block", "style": style, "markDefs": mark_defs, "children": children})
}

/// A movie document with up to ~200 cast members and ~60 Portable Text blocks.
pub(crate) fn sanity_document() -> impl Strategy<Value = Value> {
    let blocks = prop::collection::vec(
        (
            prop::collection::vec(text(), 1..4),
            prop::sample::select(vec!["normal", "h1", "h2", "blockquote"]),
            any::<bool>(),
        ),
        0..60,
    );
    (
        text(),
        prop::collection::vec(text(), 0..200),
        blocks,
        prop::collection::vec("[a-z]{2,8}", 0..5),
        0u32..10_000,
    )
        .prop_map(|(title, names, blocks, tags, popularity)| {
            let cast: Vec<Value> = names
                .into_iter()
                .enumerate()
                .map(|(i, n)| cast_member(i, &n))
                .collect();
            let body: Vec<Value> = blocks
                .iter()
                .enumerate()
                .map(|(i, (words, style, link))| block(i, words, style, *link))
                .collect();
            json!({
                "_id": "movie_1", "_type": "movie", "_rev": "r1",
                "_createdAt": "2026-01-01T00:00:00Z",
                "title": title,
                "slug": {"_type": "slug", "current": "movie-1"},
                "popularity": number(f64::from(popularity) / 100.0),
                "tags": tags,
                "castMembers": cast,
                "body": body,
            })
        })
}

/// A document and an edited copy (one to four Studio-like edits).
pub(crate) fn sanity_pair() -> impl Strategy<Value = (Value, Value)> {
    sanity_edits().prop_map(|edited| (edited.left, edited.right))
}

/// A document, an edited copy, and how much the edits wrote.
#[derive(Clone, Debug)]
pub(crate) struct Edited {
    pub(crate) left: Value,
    pub(crate) right: Value,
    pub(crate) edits: usize,
    /// Serialized size of the values the edits inserted or wrote, plus each
    /// modified item (see `edit`).
    pub(crate) written: usize,
}

pub(crate) fn sanity_edits() -> impl Strategy<Value = Edited> {
    (sanity_document(), any::<u64>(), text()).prop_map(|(left, seed, new_text)| {
        let mut right = left.clone();
        let mut dice = Dice(seed);
        let edits = 1 + dice.index(4);
        let written = (0..edits)
            .map(|_| edit(&mut right, &mut dice, &new_text))
            .sum();
        Edited {
            left,
            right,
            edits,
            written,
        }
    })
}

/// Applies one edit, returning the serialized size of what it wrote (for a
/// modification: also of the modified item).
fn edit(doc: &mut Value, dice: &mut Dice, new_text: &str) -> usize {
    let field = if dice.roll(2) == 0 {
        "castMembers"
    } else {
        "body"
    };
    let len = doc[field].as_array().map_or(0, Vec::len);
    let Some(items) = doc[field].as_array_mut() else {
        return 0;
    };
    let written = Value::from(new_text).to_string().len();
    match dice.roll(6) {
        // Insert a new keyed item.
        0 => {
            let at = dice.index(len + 1);
            let key = 1000 + dice.index(1000);
            let item = if field == "body" {
                block(key, &[new_text.to_owned()], "normal", false)
            } else {
                cast_member(key, new_text)
            };
            let size = item.to_string().len();
            items.insert(at, item);
            size
        }
        // Delete by key.
        1 if len > 0 => {
            items.remove(dice.index(len));
            0
        }
        // Move by key.
        2 if len > 1 => {
            let item = items.remove(dice.index(len));
            items.insert(dice.index(len), item);
            0
        }
        // Modify one field of one item.
        3 | 4 if len > 0 => {
            let item = &mut items[dice.index(len)];
            if field == "castMembers" {
                item["characterName"] = Value::from(new_text);
            } else if let Some(spans) = item["children"].as_array_mut() {
                let n = spans.len();
                if n > 0 {
                    let span = &mut spans[dice.index(n)];
                    let old = span["text"].as_str().unwrap_or_default().to_owned();
                    let cut = old
                        .char_indices()
                        .nth(dice.index(4))
                        .map_or(old.len(), |(i, _)| i);
                    span["text"] = Value::from(format!("{}{new_text}{}", &old[..cut], &old[cut..]));
                }
            }
            // The differ matches array elements by position, as Go does: a
            // modified item that another edit shifted is written out whole.
            written + item.to_string().len()
        }
        _ => {
            doc["title"] = Value::from(new_text);
            written
        }
    }
}

/// A long list of unkeyed references, edited: most retargeted, some
/// inserted or removed. Every object differs from its siblings in one field,
/// which is the shape where the differ caps its candidate search.
pub(crate) fn reference_list_pair() -> impl Strategy<Value = (Value, Value)> {
    (33usize..300, any::<u64>()).prop_map(|(len, seed)| {
        let reference = |id: String| json!({"_type": "reference", "_ref": id});
        let left: Vec<Value> = (0..len).map(|i| reference(format!("doc-{i}"))).collect();
        let mut dice = Dice(seed);
        let mut right = Vec::with_capacity(len);
        for (i, item) in left.iter().enumerate() {
            match dice.roll(8) {
                0 => {}
                1 => {
                    right.push(item.clone());
                    right.push(reference(format!("new-{i}")));
                }
                2 | 3 => right.push(item.clone()),
                _ => right.push(reference(format!("edited-{i}"))),
            }
        }
        (json!({"refs": left}), json!({"refs": right}))
    })
}
