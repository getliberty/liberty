//! Proptest strategies: JSON values, Sanity-like documents, pairs of similar
//! documents, and wire arrays.

use proptest::prelude::*;
use serde_json::{Map, Number, Value};

/// Object keys: few, including multi-byte ones that sort differently in
/// UTF-8 and UTF-16.
fn key() -> impl Strategy<Value = &'static str> + Clone {
    prop::sample::select(vec![
        "",
        "a",
        "b",
        "c",
        "_key",
        "é",
        "\u{1F600}",
        "\u{FFFF}",
    ])
}

/// `f` as JavaScript reads it back: an integral double within ±2^53 is an
/// integer (documents hold doubles; see `crate::documents`).
pub(crate) fn number(f: f64) -> Value {
    crate::documents::normal(&Number::from_f64(f).map_or(Value::Null, Value::Number))
}

/// JSON with few distinct keys and strings, so documents share structure.
pub(crate) fn json() -> impl Strategy<Value = Value> {
    let key = key();
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        (-3i64..1000).prop_map(Value::from),
        prop::num::f64::NORMAL.prop_map(number),
        "[ab é€\u{1F600}]{0,12}".prop_map(Value::String),
    ];
    leaf.prop_recursive(5, 64, 6, move |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            prop::collection::vec((key.clone(), inner), 0..6).prop_map(|fields| {
                Value::Object(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
            }),
        ]
    })
}

/// A document: an object at the root, as Sanity documents are.
fn document() -> impl Strategy<Value = Value> {
    prop::collection::vec((key(), json()), 1..8).prop_map(|fields| {
        Value::Object(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    })
}

/// Pairs of documents: unrelated values, unrelated documents, and (mostly)
/// a document with an edited version of itself.
pub(crate) fn pair() -> impl Strategy<Value = (Value, Value)> {
    prop_oneof![
        1 => (json(), json()),
        1 => (document(), document()),
        6 => (document(), document(), any::<u64>()).prop_map(|(left, other, seed)| {
            let right = blend(&left, &other, &mut Dice(seed), 0);
            (left, right)
        }),
    ]
}

/// Wire arrays biased towards valid opcodes and small indices.
pub(crate) fn wire_patch() -> impl Strategy<Value = Value> {
    let item = prop_oneof![
        4 => (0u64..26).prop_map(Value::from),
        2 => (0u64..4).prop_map(Value::from),
        1 => "[ab]{0,2}".prop_map(Value::String),
        1 => json(),
    ];
    prop::collection::vec(item, 0..24).prop_map(Value::Array)
}

/// Deterministic pseudo-random choices for edits.
pub(crate) struct Dice(pub(crate) u64);

impl Dice {
    pub(crate) fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }

    pub(crate) fn index(&mut self, sides: usize) -> usize {
        usize::try_from(self.roll(sides as u64)).unwrap_or(0)
    }
}

/// An edited copy of `left`: subtrees are kept, edited (fields dropped,
/// added or renamed; elements dropped, replaced, duplicated or rotated; text
/// spliced) or replaced by parts of `other`.
fn blend(left: &Value, other: &Value, dice: &mut Dice, depth: usize) -> Value {
    let roll = dice.roll(10);
    if depth > 0 && roll == 0 {
        return other.clone();
    }
    if depth > 0 && roll < 4 {
        return left.clone();
    }
    match left {
        Value::Object(l) => {
            let empty = Map::new();
            let o = other.as_object().unwrap_or(&empty);
            let mut out = Map::new();
            for (k, v) in l {
                match dice.roll(6) {
                    0 => {}
                    1 => {
                        out.insert(format!("{k}2"), v.clone());
                    }
                    _ => {
                        let partner = o.get(k).unwrap_or(v);
                        out.insert(k.clone(), blend(v, partner, dice, depth + 1));
                    }
                }
            }
            for (k, v) in o {
                if !out.contains_key(k) && dice.roll(3) == 0 {
                    out.insert(k.clone(), v.clone());
                }
            }
            Value::Object(out)
        }
        Value::Array(l) => {
            let o = other.as_array().map_or(&[][..], Vec::as_slice);
            let mut out: Vec<Value> = Vec::new();
            for (i, v) in l.iter().enumerate() {
                match dice.roll(6) {
                    0 => {}
                    1 => out.push(o.get(i).cloned().unwrap_or(Value::Null)),
                    2 => {
                        out.push(v.clone());
                        out.push(v.clone());
                    }
                    _ => out.push(blend(v, o.get(i).unwrap_or(v), dice, depth + 1)),
                }
            }
            if out.len() > 1 && dice.roll(3) == 0 {
                out.rotate_left(1);
            }
            Value::Array(out)
        }
        Value::String(l) => {
            let insert = other.as_str().unwrap_or("x");
            let from = dice.index(l.chars().count() + 1);
            let to = from + dice.index(3);
            let byte = |n: usize| l.char_indices().nth(n).map_or(l.len(), |(i, _)| i);
            Value::String(format!("{}{insert}{}", &l[..byte(from)], &l[byte(to)..]))
        }
        _ => other.clone(),
    }
}
