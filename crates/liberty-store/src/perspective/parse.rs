//! `parse_body`: the parser that turns a stored body straight into the
//! GROQ value that [`super::present`] shapes.
//!
//! Parsing goes text → [`Value`] in one pass (a serde visitor over
//! `serde_json`'s parser, no intermediate `serde_json::Value`): one
//! allocation per string, key and array, two per object (its entries and
//! its index). `serde_json` cannot say how long a container is before its
//! end, so the children of the open containers wait on one scratch stack
//! per parse and each container is built at its exact size when it closes
//! (the technique of `liberty_value::json`'s parser), instead of growing
//! by doubling and being copied into its `Arc` (audit
//! `store/parse-body-growth`). Numbers become the `f64`
//! JavaScript's `JSON.parse` gives (`float_roundtrip`: correctly rounded);
//! a number beyond `f64` (`1e400`) is a parse error, because a GROQ value
//! cannot hold infinity. Duplicate keys keep their first position and last
//! value, as `JSON.parse` does.
//!
//! The parser is handed what is left of the evaluation's scan share
//! ([`ScanRoom`]) and charges every value as it makes it (the root its
//! [`Value::HELD_BYTES`], every container, element and attribute its
//! [`Container`] bytes, which bound the peak while it is built), so a
//! document that would go past the share stops inside the parse with
//! [`StoreError::ScanTooLarge`], before the rest of it is built (SEC-1).

use std::fmt;

use liberty_groq::{Container, Key, Object, Value};
use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use super::keys::key;
use super::present::invalid;
use crate::error::{ScanLimitKind, StoreError};

/// What a document being parsed may still take of the scan share: `left`
/// bytes of the share's `limit` (for the error that names it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScanRoom {
    /// Bytes not read or parsed yet.
    pub(crate) left: u64,
    /// The whole share.
    pub(crate) limit: u64,
}

/// A stored body parsed: its value, and the bytes it holds, which the
/// scan share is charged (SEC-1).
#[derive(Debug)]
pub(crate) struct Parsed {
    pub(crate) value: Value,
    pub(crate) bytes: u64,
}

/// The GROQ value of the stored body `text` of document `stored_id`,
/// holding at most `room.left` bytes; a larger one is refused inside the
/// parse ([`StoreError::ScanTooLarge`]). `O(len(text))`.
pub(crate) fn parse_body(
    stored_id: &str,
    text: &str,
    room: ScanRoom,
) -> Result<Parsed, StoreError> {
    let mut parser = serde_json::Deserializer::from_str(text);
    let mut parse = Parse {
        held: Held {
            bytes: 0,
            room: room.left,
            over: false,
        },
        values: Vec::new(),
        entries: Vec::new(),
    };
    let parsed = parse
        .held
        .charge(Value::HELD_BYTES)
        .and_then(|()| ValueSeed(&mut parse).deserialize(&mut parser))
        .and_then(|value| parser.end().map(|()| value));
    match parsed {
        Ok(value) => Ok(Parsed {
            value,
            bytes: parse.held.bytes,
        }),
        // The only error the charge makes: the share is spent.
        Err(_) if parse.held.over => Err(StoreError::ScanTooLarge {
            kind: ScanLimitKind::Bytes,
            limit: room.limit,
        }),
        Err(error) => Err(invalid(
            stored_id,
            &format!("stored body does not parse: {error}"),
        )),
    }
}

/// The state of one parse: what it has charged, and the children of the
/// containers still open, innermost last.
struct Parse {
    held: Held,
    values: Vec<Value>,
    entries: Vec<(Key, Value)>,
}

/// The bytes the values parsed so far hold, against what is left.
struct Held {
    bytes: u64,
    room: u64,
    /// Whether a charge was refused (then the parse error is this).
    over: bool,
}

impl Held {
    /// Charges `bytes`, or refuses past the room with a parse error that
    /// stops the parse.
    fn charge<E: de::Error>(&mut self, bytes: u64) -> Result<(), E> {
        let charged = self.bytes.saturating_add(bytes);
        if charged > self.room {
            self.over = true;
            return Err(E::custom("the document goes past the scan share"));
        }
        self.bytes = charged;
        Ok(())
    }
}

/// Deserializes any JSON value into a [`Value`], charging each container
/// before making it and each element (attribute) before keeping it; the
/// value itself was charged by what holds it.
struct ValueSeed<'p>(&'p mut Parse);

impl<'de> DeserializeSeed<'de> for ValueSeed<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(ValueVisitor(self.0))
    }
}

struct ValueVisitor<'p>(&'p mut Parse);

impl<'de> Visitor<'de> for ValueVisitor<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E>(self, b: bool) -> Result<Value, E> {
        Ok(Value::Bool(b))
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "JSON numbers are doubles: rounding to nearest is what JSON.parse does"
    )]
    fn visit_i64<E>(self, n: i64) -> Result<Value, E> {
        Ok(Value::number(n as f64))
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "JSON numbers are doubles: rounding to nearest is what JSON.parse does"
    )]
    fn visit_u64<E>(self, n: u64) -> Result<Value, E> {
        Ok(Value::number(n as f64))
    }

    fn visit_f64<E>(self, n: f64) -> Result<Value, E> {
        Ok(Value::number(n))
    }

    fn visit_str<E>(self, s: &str) -> Result<Value, E> {
        Ok(Value::string(s))
    }

    /// `O(n)` for `n` elements: one exact allocation (`Drain` is
    /// `TrustedLen`, so the `Arc` slice is sized once).
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        self.0.held.charge(Container::Array.empty_bytes())?;
        let start = self.0.values.len();
        while let Some(item) = seq.next_element_seed(ValueSeed(&mut *self.0))? {
            self.0.held.charge(Container::Array.element_bytes())?;
            self.0.values.push(item);
        }
        Ok(Value::Array(self.0.values.drain(start..).collect()))
    }

    /// `O(n)` for `n` attributes: the map is allocated at its size once.
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        self.0.held.charge(Container::Object.empty_bytes())?;
        let start = self.0.entries.len();
        while let Some(key) = map.next_key_seed(KeySeed)? {
            self.0.held.charge(Container::Object.element_bytes())?;
            let value = map.next_value_seed(ValueSeed(&mut *self.0))?;
            self.0.entries.push((key, value));
        }
        let mut object = Object::with_capacity(self.0.entries.len() - start);
        // `insert` keeps a duplicate key's first position and last value.
        for (key, value) in self.0.entries.drain(start..) {
            object.insert(key, value);
        }
        Ok(Value::object(object))
    }
}

/// Deserializes an object key into a [`Key`].
struct KeySeed;

impl<'de> DeserializeSeed<'de> for KeySeed {
    type Value = Key;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Key, D::Error> {
        deserializer.deserialize_str(KeySeed)
    }
}

impl Visitor<'_> for KeySeed {
    type Value = Key;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object key")
    }

    fn visit_str<E>(self, s: &str) -> Result<Key, E> {
        Ok(key(s))
    }
}

#[cfg(test)]
mod tests {
    use liberty_groq::{Container, Value};

    use super::{ScanRoom, key, parse_body};
    use crate::error::{ScanLimitKind, StoreError};

    /// Makes this thread's shared keys, as its first parse does, so
    /// a measured parse counts only what every parse allocates.
    fn share_keys() {
        key("_id");
    }

    /// No scan share to speak of.
    const ANY: ScanRoom = ScanRoom {
        left: u64::MAX,
        limit: u64::MAX,
    };

    #[test]
    fn parses_like_the_serde_json_conversion() {
        let text =
            r#"{"_id":"a","z":1,"a":[1.5,-0,true,null,"x",{"k":{}}],"big":12345678901234567890}"#;
        let expected = Value::from(serde_json::from_str::<serde_json::Value>(text).unwrap());
        assert_eq!(parse_body("a", text, ANY).unwrap().value, expected);
    }

    /// A stored body that does not parse is a broken document, named by its
    /// id, never a scan past the share (which tells the client to narrow
    /// its query).
    #[test]
    fn a_body_that_does_not_parse_names_its_document() {
        for text in [r#"{"n":1e400}"#, r#"{"n":1} x"#, "{"] {
            let error = parse_body("doc-1", text, ANY).unwrap_err();
            assert!(
                matches!(&error, StoreError::InvalidDocument { id, .. } if id == "doc-1"),
                "{text}: {error:?}"
            );
        }
    }

    /// Every value is charged once, by what holds it: `{"a":[1,2],"b":{}}`
    /// is the root, an object of two attributes, an array of two elements
    /// and an empty object.
    #[test]
    fn parsing_charges_the_values_it_makes() {
        let bytes = |text| parse_body("a", text, ANY).unwrap().bytes;
        let object = Container::Object.bytes(2) + Container::Array.bytes(2);
        let all = Value::HELD_BYTES + object + Container::Object.bytes(0);
        assert_eq!(bytes(r#"{"a":[1,2],"b":{}}"#), all);
        assert_eq!(bytes("0"), Value::HELD_BYTES);
    }

    /// SEC-1: a document past what is left of the scan share is refused
    /// inside the parse, before the rest is built: this one is cut off at
    /// its end, so only a parse that stopped early sees the share, not the
    /// syntax error.
    #[test]
    fn a_document_past_the_room_stops_the_parse() {
        let room = ScanRoom {
            left: Value::HELD_BYTES + Container::Array.bytes(99),
            limit: 5_000,
        };
        let cut = format!("[{}", vec!["0"; 10_000].join(","));
        assert!(matches!(
            parse_body("z", &cut, room),
            Err(StoreError::ScanTooLarge {
                kind: ScanLimitKind::Bytes,
                limit: 5_000
            })
        ));
        let fits = format!("[{}]", vec!["0"; 99].join(","));
        assert!(parse_body("z", &fits, room).is_ok());
    }

    /// SEC-1: what parsing really allocates at its peak (a counting
    /// allocator, `allocation-counter`) stays within what the scan share
    /// is charged for the document: its text and the parse's charge, for
    /// the shapes that hold most per byte of text (empty objects, small
    /// objects, empty arrays) at sizes where the buffers grow.
    #[test]
    fn the_parse_peak_stays_within_its_charge() {
        share_keys();
        for item in ["{}", r#"{"a":0}"#, "[]", "0", "[0]"] {
            for n in [1, 5, 1_000, 4_097] {
                let text = format!("[{}]", vec![item; n].join(","));
                let mut charged = 0;
                let peak = allocation_counter::measure(|| {
                    charged = parse_body("p", &text, ANY).unwrap().bytes;
                })
                .bytes_max;
                let share = text.len() as u64 + charged;
                assert!(peak <= share, "{n} × {item}: peak {peak} > {share}");
            }
        }
    }

    /// A system attribute name is shared, not allocated per parse: the same
    /// document with user names of the same lengths costs one more
    /// allocation per attribute.
    #[test]
    fn system_attribute_names_are_shared() {
        share_keys();
        let count = |text: &str| {
            allocation_counter::measure(|| {
                parse_body("a", text, ANY).unwrap();
            })
            .count_total
        };
        let system = count(r#"{"_type":"a","_key":"b"}"#);
        let user = count(r#"{"_typo":"a","_kez":"b"}"#);
        assert_eq!(system + 2, user);
    }

    #[test]
    fn duplicate_keys_keep_first_position_and_last_value() {
        let value = parse_body("a", r#"{"a":1,"b":2,"a":3}"#, ANY)
            .unwrap()
            .value;
        assert_eq!(value.to_json().to_string(), r#"{"a":3,"b":2}"#);
    }
}
