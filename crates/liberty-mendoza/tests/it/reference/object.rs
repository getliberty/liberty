//! A writable object under construction on the output stack.
//!
//! Mendoza does not define field order. This builder keeps the left
//! document's order: an overwritten field stays where it was, a new field
//! (or one deleted and set again) is appended.

use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::{Map, Value};

use super::slot::Slot;

#[derive(Default)]
pub(super) struct ObjectBuilder<'a> {
    /// Fields in insertion order; `None` marks a deleted field.
    entries: Vec<Option<(Cow<'a, str>, Slot<'a>)>>,
    /// Position of every live key in `entries`.
    index: HashMap<Cow<'a, str>, usize>,
}

impl<'a> ObjectBuilder<'a> {
    /// A builder holding the fields of `map`, borrowed.
    pub(super) fn borrowing(map: &'a Map<String, Value>) -> Self {
        let mut builder = Self::with_capacity(map.len());
        for (key, value) in map {
            builder.set(Cow::Borrowed(key), Slot::Borrowed(value));
        }
        builder
    }

    /// A builder taking over the fields of `map`.
    pub(super) fn owning(map: Map<String, Value>) -> Self {
        let mut builder = Self::with_capacity(map.len());
        for (key, value) in map {
            builder.set(Cow::Owned(key), Slot::Owned(value));
        }
        builder
    }

    fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            index: HashMap::with_capacity(capacity),
        }
    }

    pub(super) fn set(&mut self, key: Cow<'a, str>, value: Slot<'a>) {
        if let Some(&position) = self.index.get(key.as_ref())
            && let Some(entry) = self.entries.get_mut(position)
        {
            *entry = Some((key, value));
            return;
        }
        self.index.insert(key.clone(), self.entries.len());
        self.entries.push(Some((key, value)));
    }

    pub(super) fn delete(&mut self, key: &str) {
        if let Some(position) = self.index.remove(key)
            && let Some(entry) = self.entries.get_mut(position)
        {
            *entry = None;
        }
    }

    pub(super) fn finish(self) -> Value {
        let mut map = Map::with_capacity(self.index.len());
        for (key, value) in self.entries.into_iter().flatten() {
            map.insert(key.into_owned(), value.into_value());
        }
        Value::Object(map)
    }
}
