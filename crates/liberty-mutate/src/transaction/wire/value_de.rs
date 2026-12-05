//! A serde `Deserializer` over a parsed [`Value`], so the patch and delete
//! readers (written against serde) decode straight from the request's
//! document value, with no detour through `serde_json::Value` or text.
//!
//! Numbers are offered as integers when they are safe integers (so integer
//! fields read them) and as doubles otherwise, `-0` included; a `Value`
//! read through it is rebuilt (O(its size)).

use std::fmt;

use liberty_value::{Value, safe_integer};
use serde::de::value::{MapDeserializer, SeqDeserializer};
use serde::de::{self, IntoDeserializer, Visitor};
use serde::forward_to_deserialize_any;

/// Why a mutation object does not have the shape its kind needs: serde's
/// message (an unknown key, a missing `id`, a wrong type).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShapeError(pub(crate) String);

impl fmt::Display for ShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ShapeError {}

impl de::Error for ShapeError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

/// Deserializes the value it borrows.
#[derive(Clone, Copy)]
pub(crate) struct ValueDeserializer<'a>(pub(crate) &'a Value);

impl IntoDeserializer<'_, ShapeError> for ValueDeserializer<'_> {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

impl<'de> de::Deserializer<'de> for ValueDeserializer<'_> {
    type Error = ShapeError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ShapeError> {
        match self.0 {
            Value::Null => visitor.visit_unit(),
            Value::Bool(b) => visitor.visit_bool(*b),
            Value::Number(n) => match safe_integer(*n) {
                Some(int) if !(*n == 0.0 && n.is_sign_negative()) => visitor.visit_i64(int),
                _ => visitor.visit_f64(*n),
            },
            Value::String(text) => visitor.visit_str(text.as_str()),
            Value::Array(items) => {
                let mut seq = SeqDeserializer::new(items.iter().map(ValueDeserializer));
                let value = visitor.visit_seq(&mut seq)?;
                seq.end()?;
                Ok(value)
            }
            Value::Object(object) => {
                let entries = object
                    .iter()
                    .map(|(key, value)| (key.as_str(), ValueDeserializer(value)));
                let mut map = MapDeserializer::new(entries);
                let value = visitor.visit_map(&mut map)?;
                map.end()?;
                Ok(value)
            }
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ShapeError> {
        match self.0 {
            Value::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct newtype_struct seq tuple
        tuple_struct map struct enum identifier ignored_any
    }
}

#[cfg(test)]
mod tests {
    use liberty_value::Value;
    use serde::Deserialize;

    use super::{ShapeError, ValueDeserializer};

    fn read<'de, T: Deserialize<'de>>(n: f64) -> Result<T, ShapeError> {
        T::deserialize(ValueDeserializer(&Value::Number(n)))
    }

    /// Safe integers are offered as integers, so integer fields read them
    /// (zero and negatives included); other numbers are not integers.
    #[test]
    fn integer_fields_read_safe_integers() {
        assert_eq!(read::<u32>(0.0), Ok(0));
        assert_eq!(read::<u32>(3.0), Ok(3));
        assert_eq!(read::<i32>(-3.0), Ok(-3));
        assert!(read::<i32>(2.5).is_err());
    }

    /// `-0` is offered as a double, so a double field keeps its sign.
    #[test]
    fn negative_zero_keeps_its_sign() {
        let zero = read::<f64>(-0.0).unwrap();
        assert!(zero == 0.0 && zero.is_sign_negative(), "{zero}");
        assert!(read::<f64>(0.0).unwrap().is_sign_positive());
    }

    /// `null` is an absent optional value; anything else is present.
    #[test]
    fn null_is_none() {
        let option = |value: &Value| Option::<bool>::deserialize(ValueDeserializer(value));
        assert_eq!(option(&Value::Null), Ok(None));
        assert_eq!(option(&Value::Bool(true)), Ok(Some(true)));
    }
}
