//! A value that is either borrowed from the left document or the patch, or
//! owned because it was rebuilt. Borrowed values are cloned once, when the
//! final document is assembled, so untouched subtrees cost nothing until then.

use serde_json::Value;

/// The `null` that `Blank` pushes.
pub(super) static NULL: Value = Value::Null;

pub(super) enum Slot<'a> {
    Borrowed(&'a Value),
    Owned(Value),
}

impl Slot<'_> {
    pub(super) fn into_value(self) -> Value {
        match self {
            Slot::Borrowed(value) => value.clone(),
            Slot::Owned(value) => value,
        }
    }
}
