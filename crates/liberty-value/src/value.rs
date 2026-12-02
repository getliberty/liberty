//! The value enum, its accessors and conversions.

use crate::{Array, Object, Str};

/// A JSON value whose arrays, objects and long strings are shared.
///
/// Clone is O(1). Editing through [`Value::get_mut`],
/// [`Object::get_mut`] or [`Array::get_mut`] copies only the containers on
/// the way that are shared with another clone.
#[derive(Clone, Debug, Default)]
pub enum Value {
    /// `null`.
    #[default]
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A double, as in JavaScript: integers above 2^53 lose precision.
    /// Parsing never produces a non-finite number; one placed here by hand
    /// is written as `null`, as `JSON.stringify` does.
    Number(f64),
    /// A string.
    String(Str),
    /// An array (a rope; see [`Array`]).
    Array(Array),
    /// An insertion-ordered object without duplicate keys.
    Object(Object),
}

impl Value {
    /// The value of attribute `key`, if this is an object that has it.
    /// O(1) for objects of more than 32 keys, a linear scan below.
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(object) => object.get(key),
            _ => None,
        }
    }

    /// The value of attribute `key` for editing, copying this object first
    /// if another clone shares it (path copy).
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Self> {
        match self {
            Self::Object(object) => object.get_mut(key),
            _ => None,
        }
    }

    /// Whether both are the same container: same storage, so certainly
    /// equal without looking inside. Scalars and strings are never `ptr_eq`;
    /// compare them with [`Value::same_as`].
    pub fn ptr_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Array(a), Self::Array(b)) => a.ptr_eq(b),
            (Self::Object(a), Self::Object(b)) => a.ptr_eq(b),
            _ => false,
        }
    }

    /// The text, if this is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            _ => None,
        }
    }

    /// The number, if this is one.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// The boolean, if this is one.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// The array, if this is one.
    pub fn as_array(&self) -> Option<&Array> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The array for editing, if this is one.
    pub fn as_array_mut(&mut self) -> Option<&mut Array> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The object, if this is one.
    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Self::Object(object) => Some(object),
            _ => None,
        }
    }

    /// The object for editing, if this is one.
    pub fn as_object_mut(&mut self) -> Option<&mut Object> {
        match self {
            Self::Object(object) => Some(object),
            _ => None,
        }
    }

    /// Whether this is `null`.
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Self::Bool(b)
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Self {
        Self::Number(n)
    }
}

impl From<i32> for Value {
    fn from(n: i32) -> Self {
        Self::Number(f64::from(n))
    }
}

impl From<u32> for Value {
    fn from(n: u32) -> Self {
        Self::Number(f64::from(n))
    }
}

impl From<&str> for Value {
    fn from(text: &str) -> Self {
        Self::String(Str::from(text))
    }
}

impl From<String> for Value {
    fn from(text: String) -> Self {
        Self::String(Str::from(text))
    }
}

impl From<Str> for Value {
    fn from(text: Str) -> Self {
        Self::String(text)
    }
}

impl From<Array> for Value {
    fn from(items: Array) -> Self {
        Self::Array(items)
    }
}

impl From<Object> for Value {
    fn from(object: Object) -> Self {
        Self::Object(object)
    }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use super::Value;
    use crate::{Array, Object, Str};

    /// Layout is a performance property. Every container holds `Value`s, so their size is memory and cache
    /// lines. Views and large objects sit behind thin pointers, so arrays and
    /// objects are 16 bytes and the string's spare tag values hold the
    /// variant: `Value` is 24 bytes, like a bare string (`serde_json`: 72).
    #[test]
    fn keeps_the_value_layout() {
        assert_eq!(size_of::<Str>(), 24);
        assert_eq!(size_of::<Array>(), 16);
        assert_eq!(size_of::<Object>(), 16);
        assert_eq!(size_of::<Value>(), 24);
    }
}
