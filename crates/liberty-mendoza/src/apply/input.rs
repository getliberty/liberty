//! Entries of the input stack: positions in the left document.

use liberty_value::{Array, KeysUtf16Order, Str, Value};

use crate::Error;

/// A field of an input object.
#[derive(Clone, Copy)]
pub(super) struct Field<'a> {
    /// Entry position in the object (not the key-order index).
    pub(super) position: usize,
    pub(super) key: &'a Str,
    pub(super) value: &'a Value,
}

#[derive(Clone)]
pub(super) struct Input<'a> {
    pub(super) value: &'a Value,
    /// The key this value was entered by, if it was entered through a field.
    pub(super) key: Option<&'a Str>,
    /// Where that field sits in the parent object (entry position): where
    /// a copy of the parent holds the same key.
    pub(super) position: Option<usize>,
    /// Containers around this value in the left document.
    pub(super) depth: usize,
    /// Field positions of an object input in key order; computed on first
    /// use (no allocation up to 32 fields).
    order: Option<KeysUtf16Order>,
}

impl<'a> Input<'a> {
    pub(super) fn new(value: &'a Value, depth: usize) -> Self {
        Self {
            value,
            key: None,
            position: None,
            depth,
            order: None,
        }
    }

    /// The input entered through `field`, nested one level deeper.
    pub(super) fn child(&self, field: Field<'a>) -> Self {
        Self {
            key: Some(field.key),
            position: Some(field.position),
            ..Self::new(field.value, self.depth + 1)
        }
    }

    /// The field at `index` in UTF-16 key order. The order is computed on
    /// the first call per entry: O(F log F), then O(1).
    pub(super) fn field(&mut self, index: usize) -> Result<Field<'a>, Error> {
        let Value::Object(object) = self.value else {
            return Err(Error::InputType {
                expected: "an object",
            });
        };
        self.order
            .get_or_insert_with(|| object.keys_utf16_order())
            .get(index)
            .and_then(|position| {
                let (key, value) = object.get_index(position)?;
                Some(Field {
                    position,
                    key,
                    value,
                })
            })
            .ok_or(Error::IndexOutOfRange {
                index,
                len: object.len(),
            })
    }

    pub(super) fn array(&self) -> Result<&'a Array, Error> {
        match self.value {
            Value::Array(items) => Ok(items),
            _ => Err(Error::InputType {
                expected: "an array",
            }),
        }
    }

    pub(super) fn string(&self) -> Result<&'a str, Error> {
        match self.value {
            Value::String(s) => Ok(s),
            _ => Err(Error::InputType {
                expected: "a string",
            }),
        }
    }
}
