//! Building an object entry by entry, allocated once at the end.

use super::{Object, UniqueEntries};
use crate::{Report, Str, Value};

/// Collects entries into a `Vec` and makes the [`Object`] in one allocation.
/// A repeated key keeps its first position and the last value (as
/// `JSON.parse` does), so the result never holds a key twice. Linear in the
/// number of entries.
#[derive(Default)]
pub struct ObjectBuilder {
    entries: UniqueEntries<Value>,
}

impl ObjectBuilder {
    /// A builder with room for `capacity` entries.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: UniqueEntries::with_capacity(capacity),
        }
    }

    /// Adds `key` with `value`, or replaces the value of an earlier equal key
    /// in place.
    pub fn insert(&mut self, key: impl Into<Str>, value: Value) {
        self.entries.insert(key, value);
    }

    /// The number of distinct keys so far.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no entry was added yet.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The object.
    pub fn build(self) -> Object {
        self.build_with_report().0
    }

    /// The object, and the work spent finding duplicate keys.
    pub fn build_with_report(self) -> (Object, Report) {
        self.entries.into_object_with_report()
    }
}

#[cfg(test)]
mod tests {
    use crate::{Object, Value};

    #[test]
    fn keeps_the_first_position_and_the_last_value_of_a_repeated_key() {
        let mut builder = Object::builder();
        builder.insert("a", Value::from(1));
        builder.insert("b", Value::from(2));
        builder.insert("a", Value::from(3));
        let object = builder.build();
        let entries: Vec<_> = object
            .iter()
            .map(|(k, v)| (k.to_string(), v.as_f64()))
            .collect();
        assert_eq!(
            entries,
            [("a".to_owned(), Some(3.0)), ("b".to_owned(), Some(2.0))]
        );
    }

    #[test]
    fn deduplicates_large_objects_through_the_index() {
        let mut builder = Object::builder();
        for round in 0..2 {
            for i in 0..100 {
                builder.insert(format!("k{i}"), Value::from(round));
            }
        }
        let object = builder.build();
        assert_eq!(object.len(), 100);
        assert_eq!(object.get("k99").and_then(Value::as_f64), Some(1.0));
        assert_eq!(object.position("k99"), Some(99));
    }
}
