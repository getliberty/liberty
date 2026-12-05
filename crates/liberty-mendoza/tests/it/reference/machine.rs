//! The patch interpreter: an input stack walking the left document and an
//! output stack building the right one.
//!
//! Semantics follow `mendoza-js` (what Studio runs). Where it would silently
//! produce `undefined` or a corrupt value, this returns an [`Error`] instead.

use std::borrow::Cow;

use serde_json::Value;

use super::input::Input;
use super::output::Output;
use super::slot::{NULL, Slot};
use liberty_mendoza::{Error, Op, Patch};

/// Applies `patch` to `left`, returning the right document.
///
/// An empty patch returns `left` unchanged.
pub(crate) fn apply_patch(left: &Value, patch: &Patch) -> Result<Value, Error> {
    let mut machine = Machine {
        input: vec![Input::new(left, None)],
        output: vec![Output::Source(Slot::Borrowed(left))],
    };
    for op in patch.ops() {
        machine.step(op)?;
    }
    let top = machine.output.pop().ok_or(Error::EmptyOutputStack)?;
    Ok(top.finish().into_value())
}

struct Machine<'a> {
    input: Vec<Input<'a>>,
    output: Vec<Output<'a>>,
}

impl<'a> Machine<'a> {
    fn step(&mut self, op: &'a Op) -> Result<(), Error> {
        match op {
            Op::Value(value) => self.push_output(Slot::Owned(Value::from(value))),
            Op::Copy => self.copy()?,
            Op::Blank => self.push_output(Slot::Borrowed(&NULL)),
            Op::ReturnIntoArray => self.return_into_array()?,
            Op::ReturnIntoObject(key) => self.return_into_object(Cow::Borrowed(key.as_str()))?,
            Op::ReturnIntoObjectSameKey => self.return_into_object_same_key()?,
            Op::PushField(index) => self.push_field(*index)?,
            Op::PushElement(index) => self.push_element(*index)?,
            Op::PushParent(n) => self.push_parent(*n)?,
            Op::Pop => self.pop()?,
            Op::PushFieldCopy(index) => {
                self.push_field(*index)?;
                self.copy()?;
            }
            Op::PushFieldBlank(index) => {
                self.push_field(*index)?;
                self.push_output(Slot::Borrowed(&NULL));
            }
            Op::PushElementCopy(index) => {
                self.push_element(*index)?;
                self.copy()?;
            }
            Op::PushElementBlank(index) => {
                self.push_element(*index)?;
                self.push_output(Slot::Borrowed(&NULL));
            }
            Op::ReturnIntoObjectPop(key) => {
                self.return_into_object(Cow::Borrowed(key.as_str()))?;
                self.pop()?;
            }
            Op::ReturnIntoObjectSameKeyPop => {
                self.return_into_object_same_key()?;
                self.pop()?;
            }
            Op::ReturnIntoArrayPop => {
                self.return_into_array()?;
                self.pop()?;
            }
            Op::ObjectSetFieldValue { value, key } => {
                self.push_output(Slot::Owned(Value::from(value)));
                self.return_into_object(Cow::Borrowed(key.as_str()))?;
            }
            Op::ObjectCopyField(index) => {
                self.push_field(*index)?;
                self.copy()?;
                self.return_into_object_same_key()?;
                self.pop()?;
            }
            Op::ObjectDeleteField(index) => self.object_delete_field(*index)?,
            Op::ArrayAppendValue(value) => self
                .top_output()?
                .array()?
                .push(Slot::Owned(Value::from(value))),
            Op::ArrayAppendSlice { left, right } => self.array_append_slice(*left, *right)?,
            Op::StringAppendString(s) => self.top_output()?.string()?.push_str(s),
            Op::StringAppendSlice { left, right } => self.string_append_slice(*left, *right)?,
        }
        Ok(())
    }

    fn top_input(&mut self) -> Result<&mut Input<'a>, Error> {
        self.input.last_mut().ok_or(Error::EmptyInputStack)
    }

    fn top_output(&mut self) -> Result<&mut Output<'a>, Error> {
        self.output.last_mut().ok_or(Error::EmptyOutputStack)
    }

    fn push_output(&mut self, slot: Slot<'a>) {
        self.output.push(Output::Source(slot));
    }

    /// Pops the output value, leaving the entry it returns into on top.
    fn pop_output(&mut self) -> Result<Slot<'a>, Error> {
        if self.output.len() < 2 {
            return Err(Error::EmptyOutputStack);
        }
        let entry = self.output.pop().ok_or(Error::EmptyOutputStack)?;
        Ok(entry.finish())
    }

    fn copy(&mut self) -> Result<(), Error> {
        let value = self.top_input()?.value;
        self.push_output(Slot::Borrowed(value));
        Ok(())
    }

    fn return_into_array(&mut self) -> Result<(), Error> {
        let value = self.pop_output()?;
        self.top_output()?.array()?.push(value);
        Ok(())
    }

    fn return_into_object(&mut self, key: Cow<'a, str>) -> Result<(), Error> {
        let value = self.pop_output()?;
        self.top_output()?.object()?.set(key, value);
        Ok(())
    }

    fn return_into_object_same_key(&mut self) -> Result<(), Error> {
        let key = self.top_input()?.key.ok_or(Error::MissingKey)?;
        self.return_into_object(Cow::Borrowed(key))
    }

    fn push_field(&mut self, index: usize) -> Result<(), Error> {
        let (key, value) = self.top_input()?.field(index)?;
        self.input.push(Input::new(value, Some(key)));
        Ok(())
    }

    fn push_element(&mut self, index: usize) -> Result<(), Error> {
        let items = self.top_input()?.array()?;
        let value = items.get(index).ok_or(Error::IndexOutOfRange {
            index,
            len: items.len(),
        })?;
        self.input.push(Input::new(value, None));
        Ok(())
    }

    fn push_parent(&mut self, n: usize) -> Result<(), Error> {
        let position = self
            .input
            .len()
            .checked_sub(n.saturating_add(2))
            .ok_or(Error::NoSuchParent)?;
        let entry = self.input.get(position).ok_or(Error::NoSuchParent)?.clone();
        self.input.push(entry);
        Ok(())
    }

    fn pop(&mut self) -> Result<(), Error> {
        self.input.pop().map(drop).ok_or(Error::EmptyInputStack)
    }

    fn object_delete_field(&mut self, index: usize) -> Result<(), Error> {
        let (key, _) = self.top_input()?.field(index)?;
        self.top_output()?.object()?.delete(key);
        Ok(())
    }

    fn array_append_slice(&mut self, left: usize, right: usize) -> Result<(), Error> {
        let items = self.top_input()?.array()?;
        let slice = items.get(left..right).ok_or(Error::SliceOutOfRange {
            left,
            right,
            len: items.len(),
        })?;
        self.top_output()?
            .array()?
            .extend(slice.iter().map(Slot::Borrowed));
        Ok(())
    }

    fn string_append_slice(&mut self, left: usize, right: usize) -> Result<(), Error> {
        let source = self.top_input()?.string()?;
        let len = source.len();
        if left > right || right > len {
            return Err(Error::SliceOutOfRange { left, right, len });
        }
        // mendoza-js: a byte index inside a character resolves to the
        // character's end.
        let end_of_char = |index: usize| {
            (index..=len)
                .find(|&at| source.is_char_boundary(at))
                .expect("the end of a string is a character boundary")
        };
        let slice = source
            .get(end_of_char(left)..end_of_char(right))
            .ok_or(Error::SliceOutOfRange { left, right, len })?;
        self.top_output()?.string()?.push_str(slice);
        Ok(())
    }
}
