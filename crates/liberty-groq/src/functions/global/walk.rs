//! Which ids a value references: the walk of `references(…)` (groq-js
//! `hasReference`), and the plain predicate over it.

use std::sync::Arc;

use crate::Error;
use crate::value::{Value, scalar_values};

/// Whether `value` references one of `ids`: `references(…)` as a plain
/// predicate, for `Constraint::References`. `O(nodes + refs * ids)`.
pub(crate) fn references_any(value: &Value, ids: &[Arc<str>]) -> bool {
    let found = Walk::new().search(value, &mut |_, id| Ok(ids.contains(id)));
    matches!(found, Ok(true))
}

/// What a [`Walk`] calls with each id a `_ref` names: `true` stops it.
pub(super) type Found<'f, 'v> = dyn FnMut(&mut Walk, &'v Arc<str>) -> Result<bool, Error> + 'f;

/// A depth-first search for `_ref`, counting the values it walks, up to a
/// limit. The one definition of which ids a value references.
pub(super) struct Walk {
    /// Values entered, the one the limit stopped at included.
    entered: usize,
    limit: usize,
}

impl Walk {
    pub(super) const fn new() -> Self {
        Self {
            entered: 0,
            limit: usize::MAX,
        }
    }

    /// The values walked.
    pub(super) fn walked(&self) -> usize {
        self.entered.min(self.limit)
    }

    /// Lets the walk visit at most `more` further values.
    pub(super) fn limit(&mut self, more: usize) {
        self.limit = self.walked().saturating_add(more);
    }

    /// Whether the limit stopped the walk.
    pub(super) fn stopped(&self) -> bool {
        self.entered > self.limit
    }

    /// Searches `value`: `found` is called with each id a `_ref` names
    /// until it returns `true`, which stops the search (so does the
    /// limit). Like groq-js `hasReference`, an object with a truthy `_ref`
    /// decides by that `_ref` alone: its other attributes are not
    /// searched. `O(nodes)`.
    pub(super) fn search<'v>(
        &mut self,
        value: &'v Value,
        found: &mut Found<'_, 'v>,
    ) -> Result<bool, Error> {
        self.entered += 1;
        if self.stopped() {
            return Ok(true);
        }
        match value {
            Value::Array(items) => {
                for item in items.iter() {
                    if self.search(item, found)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Value::Object(attributes) => match attributes.get("_ref") {
                // The object's own `_ref` decides: a string names an id,
                // any other truthy value names none.
                Some(reference) if truthy(reference) => match reference {
                    Value::String(reference) => found(self, reference),
                    _ => Ok(false),
                },
                _ => {
                    for item in attributes.values() {
                        if self.search(item, found)? {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                }
            },
            scalar_values!() => Ok(false),
        }
    }
}

/// JavaScript truthiness of a JSON value (`if (value._ref)`).
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => *n != 0.0,
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) | Value::DateTime(_) | Value::Path(_) => true,
    }
}
