//! Entries of the output stack: a value as pushed, or a writable version.
//!
//! A value becomes writable on its first write. `null` (what `Blank` pushes)
//! becomes an empty object, array or string, whichever the write needs.
//! Reopening a left container shares it: an object is copied on its first
//! overwrite, an array's elements are appended as a shared slice.
//!
//! Writable entries keep their children on scratch stacks shared by the
//! whole apply (only the top entry is ever written, so each one's children
//! are a contiguous run at the end), and allocate their value once, at its
//! exact size, when they are finished.

use liberty_value::{Str, Value};

use super::array::ArrayOut;
use super::object::{Fields, ObjectOut};
use super::slice::Slice;
use crate::Error;

/// Children of the writable entries, innermost entry's last.
#[derive(Default)]
pub(super) struct Scratch {
    pub(super) items: Vec<Value>,
    /// Object fields; `None` marks a deleted one.
    pub(super) fields: Fields,
    pub(super) text: String,
}

pub(super) struct Entry<'a> {
    output: Output<'a>,
    /// An upper bound on how deep the finished value nests (containers on
    /// its deepest path; see `super::depth`).
    pub(super) bound: usize,
}

enum Output<'a> {
    /// Not written to yet: borrowed from the left document or the patch.
    Source(&'a Value),
    Object(ObjectOut),
    Array(ArrayOut),
    /// Text in `Scratch::text[start..]`.
    String {
        start: usize,
    },
}

impl<'a> Entry<'a> {
    pub(super) fn source(value: &'a Value, bound: usize) -> Self {
        Self {
            output: Output::Source(value),
            bound,
        }
    }

    /// The finished value: shared if it was never written to.
    pub(super) fn finish(self, scratch: &mut Scratch) -> Value {
        match self.output {
            Output::Source(value) => value.clone(),
            Output::Object(object) => Value::Object(object.finish(&mut scratch.fields)),
            Output::Array(array) => Value::Array(array.finish(&mut scratch.items)),
            Output::String { start } => {
                // `start` is a length the text had: a character boundary.
                let text = Str::new(&scratch.text[start..]);
                scratch.text.truncate(start);
                Value::String(text)
            }
        }
    }

    /// Records a child that nests at most `bound` levels.
    pub(super) fn contain(&mut self, bound: usize) {
        self.bound = self.bound.max(bound.saturating_add(1));
    }

    pub(super) fn object(&mut self, fields: &Fields) -> Result<&mut ObjectOut, Error> {
        if let Output::Source(value) = self.output {
            self.output = Output::Object(match value {
                Value::Object(object) => ObjectOut::Edit(object.clone()),
                Value::Null => ObjectOut::empty(fields),
                _ => return Err(output_type("an object")),
            });
            self.bound = self.bound.max(1);
        }
        match &mut self.output {
            Output::Object(object) => Ok(object),
            _ => Err(output_type("an object")),
        }
    }

    pub(super) fn array(&mut self, items: &mut Vec<Value>) -> Result<&mut ArrayOut, Error> {
        if let Output::Source(value) = self.output {
            let mut array = ArrayOut::new(items);
            match value {
                Value::Array(source) => {
                    let whole = Slice::within(0, source.len(), source.len())?;
                    array.append(source, whole, items)?;
                }
                Value::Null => {}
                _ => return Err(output_type("an array")),
            }
            self.output = Output::Array(array);
            self.bound = self.bound.max(1);
        }
        match &mut self.output {
            Output::Array(array) => Ok(array),
            _ => Err(output_type("an array")),
        }
    }

    pub(super) fn string<'s>(&mut self, text: &'s mut String) -> Result<&'s mut String, Error> {
        if let Output::Source(value) = self.output {
            let start = text.len();
            match value {
                Value::String(source) => text.push_str(source),
                Value::Null => {}
                _ => return Err(output_type("a string")),
            }
            self.output = Output::String { start };
        }
        match &self.output {
            Output::String { .. } => Ok(text),
            _ => Err(output_type("a string")),
        }
    }
}

fn output_type(expected: &'static str) -> Error {
    Error::OutputType { expected }
}
