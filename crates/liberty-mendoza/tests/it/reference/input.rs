//! Entries of the input stack: positions in the left document.

use std::rc::Rc;

use serde_json::Value;

use super::key_order::compare_keys;
use liberty_mendoza::Error;

type Fields<'a> = Rc<[(&'a str, &'a Value)]>;

#[derive(Clone)]
pub(super) struct Input<'a> {
    pub(super) value: &'a Value,
    /// The key this value was entered by, if it was entered through a field.
    pub(super) key: Option<&'a str>,
    /// The fields of an object input, sorted by key; computed on first use.
    fields: Option<Fields<'a>>,
}

impl<'a> Input<'a> {
    pub(super) fn new(value: &'a Value, key: Option<&'a str>) -> Self {
        Self {
            value,
            key,
            fields: None,
        }
    }

    /// The field at `index` in the sorted key order (UTF-16 code units).
    pub(super) fn field(&mut self, index: usize) -> Result<(&'a str, &'a Value), Error> {
        if let Some(fields) = &self.fields {
            return field_at(fields, index);
        }
        let Value::Object(map) = self.value else {
            return Err(Error::InputType {
                expected: "an object",
            });
        };
        let mut sorted: Vec<(&str, &Value)> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
        sorted.sort_unstable_by(|a, b| compare_keys(a.0, b.0));
        field_at(self.fields.insert(sorted.into()), index)
    }

    pub(super) fn array(&self) -> Result<&'a [Value], Error> {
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

fn field_at<'a>(
    fields: &[(&'a str, &'a Value)],
    index: usize,
) -> Result<(&'a str, &'a Value), Error> {
    fields.get(index).copied().ok_or(Error::IndexOutOfRange {
        index,
        len: fields.len(),
    })
}
