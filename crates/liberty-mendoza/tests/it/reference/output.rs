//! Entries of the output stack: a value as pushed, or a writable copy of it.
//!
//! A value becomes writable on its first write. `null` (what `Blank` pushes)
//! becomes an empty object, array or string, whichever the write needs.

use serde_json::Value;

use super::object::ObjectBuilder;
use super::slot::Slot;
use liberty_mendoza::Error;

pub(super) enum Output<'a> {
    /// Not written to yet.
    Source(Slot<'a>),
    Object(ObjectBuilder<'a>),
    Array(Vec<Slot<'a>>),
    String(String),
}

impl<'a> Output<'a> {
    /// The finished value, still borrowed if it was never written to.
    pub(super) fn finish(self) -> Slot<'a> {
        match self {
            Output::Source(slot) => slot,
            Output::Object(builder) => Slot::Owned(builder.finish()),
            Output::Array(items) => Slot::Owned(Value::Array(
                items.into_iter().map(Slot::into_value).collect(),
            )),
            Output::String(s) => Slot::Owned(Value::String(s)),
        }
    }

    pub(super) fn object(&mut self) -> Result<&mut ObjectBuilder<'a>, Error> {
        if let Output::Source(slot) = self {
            let builder = match std::mem::replace(slot, Slot::Owned(Value::Null)) {
                Slot::Borrowed(Value::Object(map)) => ObjectBuilder::borrowing(map),
                Slot::Owned(Value::Object(map)) => ObjectBuilder::owning(map),
                Slot::Borrowed(Value::Null) | Slot::Owned(Value::Null) => ObjectBuilder::default(),
                other => {
                    *slot = other;
                    return Err(Error::OutputType {
                        expected: "an object",
                    });
                }
            };
            *self = Output::Object(builder);
        }
        match self {
            Output::Object(builder) => Ok(builder),
            _ => Err(Error::OutputType {
                expected: "an object",
            }),
        }
    }

    pub(super) fn array(&mut self) -> Result<&mut Vec<Slot<'a>>, Error> {
        if let Output::Source(slot) = self {
            let items = match std::mem::replace(slot, Slot::Owned(Value::Null)) {
                Slot::Borrowed(Value::Array(items)) => items.iter().map(Slot::Borrowed).collect(),
                Slot::Owned(Value::Array(items)) => items.into_iter().map(Slot::Owned).collect(),
                Slot::Borrowed(Value::Null) | Slot::Owned(Value::Null) => Vec::new(),
                other => {
                    *slot = other;
                    return Err(Error::OutputType {
                        expected: "an array",
                    });
                }
            };
            *self = Output::Array(items);
        }
        match self {
            Output::Array(items) => Ok(items),
            _ => Err(Error::OutputType {
                expected: "an array",
            }),
        }
    }

    pub(super) fn string(&mut self) -> Result<&mut String, Error> {
        if let Output::Source(slot) = self {
            let string = match std::mem::replace(slot, Slot::Owned(Value::Null)) {
                Slot::Borrowed(Value::String(s)) => s.clone(),
                Slot::Owned(Value::String(s)) => s,
                Slot::Borrowed(Value::Null) | Slot::Owned(Value::Null) => String::new(),
                other => {
                    *slot = other;
                    return Err(Error::OutputType {
                        expected: "a string",
                    });
                }
            };
            *self = Output::String(string);
        }
        match self {
            Output::String(s) => Ok(s),
            _ => Err(Error::OutputType {
                expected: "a string",
            }),
        }
    }
}
