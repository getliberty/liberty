//! The runtime value every GROQ expression evaluates to.

use std::sync::Arc;

use super::{DateTime, Object, PathPattern};

/// A GROQ value.
///
/// Cloning is cheap: strings, arrays, objects and paths are shared behind
/// [`Arc`], so scopes (`@`, `^`) and filters never deep-copy documents.
///
/// Invariant: a [`Value::Number`] is always finite. Build numbers with
/// [`Value::number`], which turns `NaN` and infinities into [`Value::Null`]
/// as the spec requires.
///
/// The derived [`PartialEq`] is structural equality for Rust code and tests
/// (`[1] == [1]` holds). It is **not** GROQ `==`; use
/// [`equal`](crate::equal) for that.
///
/// Extension point: geo values (`geo::*` functions) will be added as one more
/// variant holding an `Arc` of the geometry. Every `match` over `Value` in
/// `semantics` treats unknown kinds through its catch-all arm, which gives the
/// spec's "other types" behaviour (unequal, incomparable, ordered last).
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// The unknown value.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A finite IEEE 754 double.
    Number(f64),
    /// UTF-8 text.
    String(Arc<str>),
    /// An ordered list of values.
    Array(Arc<[Value]>),
    /// Attributes keyed by name.
    Object(Arc<Object>),
    /// An instant in UTC, made by `dateTime()`.
    DateTime(DateTime),
    /// A path pattern, made by `path()`.
    Path(Arc<PathPattern>),
}

/// The pattern of the scalar values: the [`Value`]s that hold no other
/// value (null, booleans, numbers, strings, datetimes, paths). An
/// exhaustive match that walks into arrays and objects names the rest by
/// it, as one whole arm, so a new scalar kind joins all of them at once.
macro_rules! scalar_values {
    () => {
        $crate::value::Value::Null
            | $crate::value::Value::Bool(_)
            | $crate::value::Value::Number(_)
            | $crate::value::Value::String(_)
            | $crate::value::Value::DateTime(_)
            | $crate::value::Value::Path(_)
    };
}
pub(crate) use scalar_values;

impl Value {
    /// Bytes one value holds besides its text (SEC-1, I1): its slot in the
    /// array or object that holds it, and the reference counts of the
    /// allocation it may own (`Arc`). Every materialised, cached or parsed
    /// value is charged this, and the array or object holding it its
    /// [`Container`](super::Container) bytes, so byte limits bound structure too: ten
    /// million one-character strings are about 400 MB, not ten million
    /// bytes.
    pub const HELD_BYTES: u64 = (size_of::<Self>() + 2 * size_of::<usize>()) as u64;

    /// A number, or [`Value::Null`] when `n` is not finite.
    pub fn number(n: f64) -> Self {
        if n.is_finite() {
            Self::Number(n)
        } else {
            Self::Null
        }
    }

    /// A string value.
    pub fn string(text: impl Into<Arc<str>>) -> Self {
        Self::String(text.into())
    }

    /// An array value.
    pub fn array(items: impl Into<Arc<[Value]>>) -> Self {
        Self::Array(items.into())
    }

    /// An object value.
    pub fn object(attributes: Object) -> Self {
        Self::Object(Arc::new(attributes))
    }

    /// A path value compiled from `pattern`.
    pub fn path(pattern: &str) -> Self {
        Self::Path(Arc::new(PathPattern::new(pattern)))
    }

    /// The GROQ type name, as used in the spec.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "boolean",
            Self::Number(_) => "number",
            Self::String(_) => "string",
            Self::Array(_) => "array",
            Self::Object(_) => "object",
            Self::DateTime(_) => "datetime",
            Self::Path(_) => "path",
        }
    }

    /// Whether this is [`Value::Null`].
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// The boolean, if this is one.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// The number, if this is one.
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// The text, if this is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    /// The elements, if this is an array.
    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The attributes, if this is an object.
    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Self::Object(attributes) => Some(attributes),
            _ => None,
        }
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Self::Bool(b)
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Self {
        Self::number(n)
    }
}

impl From<&str> for Value {
    fn from(text: &str) -> Self {
        Self::string(text)
    }
}

impl From<String> for Value {
    fn from(text: String) -> Self {
        Self::string(text)
    }
}

impl From<Vec<Value>> for Value {
    fn from(items: Vec<Value>) -> Self {
        Self::array(items)
    }
}

impl From<DateTime> for Value {
    fn from(instant: DateTime) -> Self {
        Self::DateTime(instant)
    }
}

impl From<Object> for Value {
    fn from(attributes: Object) -> Self {
        Self::object(attributes)
    }
}

#[cfg(test)]
mod tests {
    use super::{Object, Value};
    use crate::value::{DateTime, Key};

    #[test]
    fn non_finite_numbers_become_null() {
        assert_eq!(Value::number(f64::NAN), Value::Null);
        assert_eq!(Value::number(f64::INFINITY), Value::Null);
        assert_eq!(Value::from(f64::NEG_INFINITY), Value::Null);
        assert_eq!(Value::number(1.5), Value::Number(1.5));
    }

    #[test]
    fn type_names_follow_the_spec() {
        let mut attributes = Object::new();
        attributes.insert(Key::from("a"), Value::Null);
        let instant = DateTime::parse("2020-01-01T00:00:00Z").map_or(Value::Null, Value::from);
        let cases = [
            (Value::Null, "null"),
            (Value::from(true), "boolean"),
            (Value::from(1.0), "number"),
            (Value::from("x"), "string"),
            (Value::from(vec![Value::Null]), "array"),
            (Value::from(attributes), "object"),
            (instant, "datetime"),
            (Value::path("a.*"), "path"),
        ];
        for (value, name) in cases {
            assert_eq!(value.type_name(), name);
        }
    }

    #[test]
    fn accessors_only_match_their_type() {
        assert_eq!(Value::from(true).as_bool(), Some(true));
        assert_eq!(Value::from(2.0).as_number(), Some(2.0));
        assert_eq!(Value::from("x").as_str(), Some("x"));
        assert_eq!(Value::from(String::from("y")).as_bool(), None);
        assert_eq!(Value::Null.as_number(), None);
        assert!(Value::Null.is_null());
        assert_eq!(
            Value::array(vec![Value::Null])
                .as_array()
                .map(<[Value]>::len),
            Some(1)
        );
        assert!(
            Value::object(Object::new())
                .as_object()
                .is_some_and(Object::is_empty)
        );
        assert_eq!(Value::from("x").as_array(), None);
        assert_eq!(Value::from("x").as_object(), None);
    }
}
