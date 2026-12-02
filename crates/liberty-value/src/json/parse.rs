//! JSON in through serde, straight into [`Value`]: no intermediate
//! `serde_json::Value`, keys read without an owned `String`, and children
//! collected on one scratch stack per parse so each container is allocated
//! once, at its exact size.

use std::fmt;
use std::str::FromStr;

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use super::surrogate;
use crate::object::Dedupe;
use crate::{Array, Error, Object, Report, Str, Value};

/// The deepest arrays and objects may nest: a top-level container is level
/// one. The limit bounds the recursion of every walk over a parsed value,
/// and of dropping one. Sanity's own limit is unverified (reference-oracle
/// case `document-depth-limit`).
///
/// The home of the document nesting limit. Mendoza and mutate
/// (`depth.rs`) import it.
pub const MAX_DEPTH: usize = 128;

impl FromStr for Value {
    type Err = Error;

    /// Parses JSON text; see [`Value::from_slice`]. Faster than
    /// `from_slice`: the text is known to be UTF-8 already.
    fn from_str(json: &str) -> Result<Self, Error> {
        parse(serde_json::Deserializer::from_str(json), json.as_bytes()).map(|(value, _)| value)
    }
}

impl Value {
    /// Parses JSON bytes, checking that strings are UTF-8. Numbers become
    /// doubles, as `JSON.parse` makes them (`float_roundtrip` precision); a
    /// repeated object key keeps its first position and the last value.
    /// O(input).
    pub fn from_slice(json: &[u8]) -> Result<Self, Error> {
        Self::parse_with_report(json).map(|(value, _)| value)
    }

    /// [`Value::from_slice`], with the work done: values built plus key
    /// comparisons and hash operations for duplicate keys.
    pub fn parse_with_report(json: &[u8]) -> Result<(Self, Report), Error> {
        parse(serde_json::Deserializer::from_slice(json), json)
    }
}

/// Parses one value from `deserializer` (reading `json`) and checks nothing
/// follows it.
fn parse<'de, R: serde_json::de::Read<'de>>(
    mut deserializer: serde_json::Deserializer<R>,
    json: &[u8],
) -> Result<(Value, Report), Error> {
    let mut scratch = Scratch::default();
    // `ValueSeed` enforces `MAX_DEPTH` itself, before recursing.
    deserializer.disable_recursion_limit();
    let parsed = ValueSeed {
        scratch: &mut scratch,
        depth: 0,
    }
    .deserialize(&mut deserializer)
    .and_then(|value| deserializer.end().map(|()| value));
    match parsed {
        Ok(value) => Ok((value, Report { work: scratch.work })),
        Err(_) if scratch.too_deep => Err(Error::TooDeep { max: MAX_DEPTH }),
        Err(error) => Err(syntax(error, json)),
    }
}

/// The error for a failed parse: a lone surrogate escape at or before
/// where `serde_json` stopped is the cause (its own message for it is
/// misleading), otherwise `serde_json`'s error.
fn syntax(error: serde_json::Error, json: &[u8]) -> Error {
    let stopped = surrogate::Position {
        line: error.line(),
        column: error.column(),
    };
    match surrogate::find(json) {
        Some(at) if at <= stopped => Error::LoneSurrogate {
            line: at.line,
            column: at.column,
        },
        _ => Error::Syntax(error),
    }
}

/// Lets a `Value` sit inside any serde type. Depth is limited to
/// [`MAX_DEPTH`] here as well (`serde_json` alone stops at 127 levels).
impl<'de> de::Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut scratch = Scratch::default();
        ValueSeed {
            scratch: &mut scratch,
            depth: 0,
        }
        .deserialize(deserializer)
    }
}

/// Children of the containers being parsed, innermost last.
#[derive(Default)]
struct Scratch {
    values: Vec<Value>,
    entries: Vec<(Str, Value)>,
    too_deep: bool,
    work: usize,
}

struct ValueSeed<'s> {
    scratch: &'s mut Scratch,
    /// Containers around the value being parsed.
    depth: usize,
}

impl ValueSeed<'_> {
    /// The seed for a child of a container at `self.depth + 1`, or an error
    /// if that container is too deep.
    fn enter<E: de::Error>(&mut self) -> Result<ValueSeed<'_>, E> {
        let depth = self.depth + 1;
        if depth > MAX_DEPTH {
            self.scratch.too_deep = true;
            return Err(E::custom(format_args!(
                "JSON nests deeper than {MAX_DEPTH} levels"
            )));
        }
        Ok(ValueSeed {
            scratch: &mut *self.scratch,
            depth,
        })
    }
}

impl<'de> DeserializeSeed<'de> for ValueSeed<'_> {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ValueSeed<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        self.scratch.work += 1;
        Ok(Value::Null)
    }
    fn visit_none<E>(self) -> Result<Value, E> {
        self.scratch.work += 1;
        Ok(Value::Null)
    }
    fn visit_bool<E>(self, b: bool) -> Result<Value, E> {
        self.scratch.work += 1;
        Ok(Value::Bool(b))
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "JSON numbers are doubles in JavaScript"
    )]
    fn visit_i64<E>(self, n: i64) -> Result<Value, E> {
        self.scratch.work += 1;
        Ok(Value::Number(n as f64))
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "JSON numbers are doubles in JavaScript"
    )]
    fn visit_u64<E>(self, n: u64) -> Result<Value, E> {
        self.scratch.work += 1;
        Ok(Value::Number(n as f64))
    }
    fn visit_f64<E: de::Error>(self, n: f64) -> Result<Value, E> {
        if !n.is_finite() {
            return Err(E::custom(format_args!("number {n} is not finite")));
        }
        self.scratch.work += 1;
        Ok(Value::Number(n))
    }
    fn visit_str<E>(self, text: &str) -> Result<Value, E> {
        self.scratch.work += 1;
        Ok(Value::String(Str::from(text)))
    }
    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Value, A::Error> {
        let start = self.scratch.values.len();
        while let Some(item) = seq.next_element_seed(self.enter()?)? {
            self.scratch.values.push(item);
        }
        self.scratch.work += 1;
        let items: Array = self.scratch.values.drain(start..).collect();
        Ok(Value::Array(items))
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Value, A::Error> {
        let start = self.scratch.entries.len();
        let mut dedupe = Dedupe::default();
        // Checked before the first key, so an empty object counts too.
        self.enter::<A::Error>()?;
        while let Some(key) = map.next_key_seed(KeySeed)? {
            let value = map.next_value_seed(self.enter()?)?;
            let scratch = &mut *self.scratch;
            dedupe.insert(&mut scratch.entries, start, key, value, &mut scratch.work);
        }
        self.scratch.work += 1;
        let entries = self.scratch.entries.drain(start..);
        Ok(Value::Object(Object::from_unique(
            entries,
            dedupe.into_index(),
        )))
    }
}

/// Object keys, borrowed from the input where serde can.
struct KeySeed;

impl<'de> DeserializeSeed<'de> for KeySeed {
    type Value = Str;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Str, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl Visitor<'_> for KeySeed {
    type Value = Str;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object key")
    }
    fn visit_str<E>(self, text: &str) -> Result<Str, E> {
        Ok(Str::from(text))
    }
}
