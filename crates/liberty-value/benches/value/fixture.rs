//! Deterministic Sanity-shaped documents and the patches Studio sends.
//!
//! The article has Portable Text (`body`, three spans per block, marks and
//! link annotations), a keyed reference array (`castMembers`), and the
//! `fields`/`counters` objects the 50-op patch of the mutate bench touches.
//! Moved from the document value spike (`benches/doc-spike/src/fixture.rs`).

use serde_json::{Value, json};

/// One step of a path: `name`, `[_key=="k"]` or `[i]` (negative from the end).
#[derive(Clone, Debug)]
pub(crate) enum Seg {
    Field(String),
    Key(String),
    Index(isize),
}

/// What an operation does at its path.
#[derive(Clone, Debug)]
pub(crate) enum OpKind<V> {
    Set(V),
    SetIfMissing(V),
    Unset,
    Inc(f64),
    /// Insert the items after the array element the path names.
    InsertAfter(Vec<V>),
}

/// A patch operation on a value type `V`.
#[derive(Clone, Debug)]
pub(crate) struct Op<V> {
    pub(crate) path: Vec<Seg>,
    pub(crate) kind: OpKind<V>,
}

impl<V> Op<V> {
    /// The same operation with its values converted.
    pub(crate) fn try_map<W, E>(&self, convert: impl Fn(&V) -> Result<W, E>) -> Result<Op<W>, E> {
        let kind = match &self.kind {
            OpKind::Set(v) => OpKind::Set(convert(v)?),
            OpKind::SetIfMissing(v) => OpKind::SetIfMissing(convert(v)?),
            OpKind::Unset => OpKind::Unset,
            OpKind::Inc(n) => OpKind::Inc(*n),
            OpKind::InsertAfter(items) => {
                OpKind::InsertAfter(items.iter().map(convert).collect::<Result<_, E>>()?)
            }
        };
        Ok(Op {
            path: self.path.clone(),
            kind,
        })
    }
}

/// A named document with its JSON text and the edits benchmarked on it.
pub(crate) struct Workload {
    pub(crate) name: &'static str,
    pub(crate) json: Value,
    pub(crate) text: String,
    /// One deep field: a span's text in the middle block.
    pub(crate) one: Vec<Op<Value>>,
    /// The 51-operation patch.
    pub(crate) many: Vec<Op<Value>>,
}

pub(crate) fn all() -> Vec<Workload> {
    vec![
        workload("10KB", 15, 6),
        workload("1MB", 1_300, 2_000),
        keyed_10k(),
    ]
}

/// 10,000 keyed cast members; the single edit renames the middle one, so
/// a path copy has to copy the 10k-element array once.
fn keyed_10k() -> Workload {
    let mut w = workload("keyed10k", 8, 10_000);
    w.one = vec![Op {
        path: vec![
            field("castMembers"),
            Seg::Key("k05000".to_owned()),
            field("characterName"),
        ],
        kind: OpKind::Set(json!("EVE")),
    }];
    w
}

fn workload(name: &'static str, blocks: usize, cast: usize) -> Workload {
    let json = article(blocks, cast);
    let text = serde_json::to_string(&json).expect("the article serializes");
    let mid = blocks / 2;
    Workload {
        name,
        one: vec![Op {
            path: span_text(mid),
            kind: OpKind::Set(json!("An edited sentence.")),
        }],
        many: many_ops(blocks),
        json,
        text,
    }
}

const WORDS: &[&str] = &[
    "sanity",
    "content",
    "lake",
    "document",
    "patch",
    "mutation",
    "dataset",
    "query",
    "groq",
    "portable",
    "text",
    "block",
    "span",
    "mark",
    "annotation",
    "reference",
    "asset",
    "image",
    "café",
    "naïve",
    "\"quoted\"",
    "line\nbreak",
    "emoji 🚀",
    "release",
    "draft",
    "published",
];

fn sentence(seed: usize, n: usize) -> String {
    let mut out = String::new();
    for i in 0..n {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(WORDS[(seed * 31 + i * 7) % WORDS.len()]);
    }
    out
}

fn span(block: usize, i: usize) -> Value {
    let marks = match (block + i) % 5 {
        0 => json!(["strong"]),
        1 => json!([format!("l{block}")]),
        _ => json!([]),
    };
    json!({
        "_key": format!("b{block}s{i}"),
        "_type": "span",
        "marks": marks,
        "text": sentence(block * 3 + i, 8 + (block + i) % 9),
    })
}

fn block(i: usize) -> Value {
    json!({
        "_key": format!("b{i}"),
        "_type": "block",
        "style": if i.is_multiple_of(10) { "h2" } else { "normal" },
        "markDefs": [{"_key": format!("l{i}"), "_type": "link", "href": format!("https://example.com/{i}")}],
        "children": [span(i, 0), span(i, 1), span(i, 2)],
    })
}

fn cast_member(i: usize) -> Value {
    json!({
        "_key": format!("k{i:05}"),
        "_type": "castMember",
        "characterName": format!("Character {i}"),
        "order": i,
        "person": {"_ref": format!("person_{}", i % 97), "_type": "reference"},
    })
}

fn article(blocks: usize, cast: usize) -> Value {
    let fields: serde_json::Map<String, Value> = (0..30)
        .map(|i| (format!("f{i}"), json!(format!("old {i}"))))
        .collect();
    json!({
        "_id": "article-1",
        "_type": "article",
        "_rev": "kz3Pn7Ylm8iQ8LwXYoM0aH",
        "_createdAt": "2026-01-01T00:00:00Z",
        "_updatedAt": "2026-06-01T12:00:00Z",
        "title": "Patching documents at speed",
        "subtitle": "An old subtitle",
        "slug": {"_type": "slug", "current": "patching-documents-at-speed"},
        "author": {"_type": "reference", "_ref": "author-1"},
        "categories": [
            {"_key": "c1", "_type": "reference", "_ref": "category-1"},
            {"_key": "c2", "_type": "reference", "_ref": "category-2"},
        ],
        "seo": {"title": "Patching", "description": "Old description"},
        "views": 10,
        "popularity": 12.5,
        "fields": fields,
        "counters": {"a": 1, "b": 2, "c": 3, "d": 4, "e": 5},
        "poster": {"_type": "image", "asset": {"_ref": "image-abc-780x1170-jpg", "_type": "reference"}},
        "castMembers": (0..cast).map(cast_member).collect::<Vec<_>>(),
        "body": (0..blocks).map(block).collect::<Vec<_>>(),
    })
}

fn field(name: &str) -> Seg {
    Seg::Field(name.to_owned())
}

fn span_text(block: usize) -> Vec<Seg> {
    vec![
        field("body"),
        Seg::Key(format!("b{block}")),
        field("children"),
        Seg::Key(format!("b{block}s1")),
        field("text"),
    ]
}

fn op(path: Vec<Seg>, kind: OpKind<Value>) -> Op<Value> {
    Op { path, kind }
}

/// The mutate bench's "many" patch, spread over the whole body: 51 ops.
fn many_ops(blocks: usize) -> Vec<Op<Value>> {
    let mut ops = vec![
        op(vec![field("meta")], OpKind::SetIfMissing(json!({}))),
        op(
            vec![field("meta"), field("tags")],
            OpKind::SetIfMissing(json!([])),
        ),
        op(
            vec![field("seo"), field("keywords")],
            OpKind::SetIfMissing(json!([])),
        ),
    ];
    for i in 0..30 {
        let path = vec![field("fields"), field(&format!("f{i}"))];
        ops.push(op(path, OpKind::Set(json!(format!("value {i}")))));
    }
    for i in 0..8 {
        let target = i * blocks / 8;
        ops.push(op(span_text(target), OpKind::Set(json!(sentence(i, 5)))));
    }
    ops.push(op(vec![field("subtitle")], OpKind::Unset));
    ops.push(op(vec![field("fields"), field("f29")], OpKind::Unset));
    let c2 = vec![field("categories"), Seg::Key("c2".to_owned())];
    ops.push(op(c2, OpKind::Unset));
    for (name, by) in [("a", 1.0), ("b", 2.0), ("c", 3.0), ("d", -1.0), ("e", -2.0)] {
        ops.push(op(vec![field("counters"), field(name)], OpKind::Inc(by)));
    }
    ops.push(op(vec![field("views")], OpKind::Inc(1.0)));
    let last = vec![field("body"), Seg::Index(-1)];
    ops.push(op(last, OpKind::InsertAfter(vec![block(blocks + 1)])));
    ops
}
