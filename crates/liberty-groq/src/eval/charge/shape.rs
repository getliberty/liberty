//! The size of a value that already exists, measured to charge an
//! operation that walks or copies it before the operation runs.

use super::cost::text_bytes;
use crate::value::{Value, scalar_values};

/// The size of one value: one uncharged `O(size)` walk that allocates
/// nothing, far cheaper than the conversion or comparison it pays for.
pub(crate) struct Shape {
    /// Values in it, itself included.
    pub(crate) nodes: usize,
    /// Levels of nesting, 1 for a scalar.
    pub(crate) depth: usize,
    /// Bytes of text a comparison reads: strings, paths and object keys.
    pub(crate) bytes: usize,
}

impl Shape {
    pub(crate) fn of(value: &Value) -> Self {
        match value {
            Value::Array(items) => Self::over(items.iter().map(|item| (0, item))),
            Value::Object(object) => {
                Self::over(object.iter().map(|(key, item)| (key.as_str().len(), item)))
            }
            scalar_values!() => Self {
                nodes: 1,
                depth: 1,
                bytes: text_bytes(value),
            },
        }
    }

    /// A container of `children`, each with the bytes of its key.
    fn over<'v>(children: impl Iterator<Item = (usize, &'v Value)>) -> Self {
        let empty = Self {
            nodes: 1,
            depth: 1,
            bytes: 0,
        };
        children.fold(empty, |shape, (key, child)| {
            let child = Self::of(child);
            Self {
                nodes: shape.nodes.saturating_add(child.nodes),
                depth: shape.depth.max(child.depth.saturating_add(1)),
                bytes: shape.bytes.saturating_add(key).saturating_add(child.bytes),
            }
        })
    }
}
