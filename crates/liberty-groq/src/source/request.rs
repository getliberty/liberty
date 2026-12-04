//! What the evaluator asks a source to scan.

use super::Constraint;
use crate::semantics::Direction;
use crate::value::{Key, Value};

/// A scan of `*`: the constraints the whole filter implies, the order and
/// the slice the query applies afterwards.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScanRequest {
    /// A conjunction implied by the filter; empty means "everything".
    pub constraints: Vec<Constraint>,
    /// Whether the filter has parts the constraints do not express.
    pub residual: Residual,
    /// `order(…)` keys applied after the filter, outermost first.
    pub order: Vec<OrderKey>,
    /// The slice applied after the order.
    pub slice: Option<Slice>,
}

/// Whether a filter has parts a [`ScanRequest`]'s constraints do not
/// express (the evaluator re-applies the whole filter either way).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Residual {
    /// The constraints are the whole filter.
    #[default]
    None,
    /// Part of the filter is not expressed as constraints.
    Some,
}

/// A plain attribute chain `a.b.c` (each key a GROQ identifier).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttrPath(Vec<Key>);

/// One `order()` key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderKey {
    pub path: AttrPath,
    pub direction: Direction,
}

/// A half-open range of result positions, from non-negative constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slice {
    pub start: usize,
    pub end: usize,
}

impl ScanRequest {
    /// Every document, nothing pushed down.
    pub fn everything() -> Self {
        Self::default()
    }
}

impl AttrPath {
    /// The path through `keys`, outermost first.
    pub fn new(keys: Vec<Key>) -> Self {
        Self(keys)
    }

    /// The keys, outermost first.
    pub fn keys(&self) -> &[Key] {
        &self.0
    }

    /// Whether the path is the one top-level attribute `key`.
    pub(crate) fn is_single(&self, key: &str) -> bool {
        matches!(self.0.as_slice(), [only] if only.as_str() == key)
    }

    /// The value at this path in `doc`; `None` (GROQ null) when a step is
    /// missing or not an object.
    pub fn get<'v>(&self, doc: &'v Value) -> Option<&'v Value> {
        self.0
            .iter()
            .try_fold(doc, |value, key| value.as_object()?.get(key.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{AttrPath, ScanRequest};
    use crate::value::{Key, Value};

    fn path(keys: &[&str]) -> AttrPath {
        AttrPath::new(keys.iter().map(|k| Key::from(*k)).collect())
    }

    #[test]
    fn paths_walk_objects_only() {
        let doc = Value::from(json!({"a": {"b": 1}, "c": [1]}));
        assert_eq!(path(&["a", "b"]).get(&doc), Some(&Value::Number(1.0)));
        assert_eq!(path(&["c", "0"]).get(&doc), None);
        assert_eq!(path(&["x"]).get(&doc), None);
        assert_eq!(path(&["a", "b"]).keys().len(), 2);
        assert_eq!(ScanRequest::everything().constraints, []);
    }
}
