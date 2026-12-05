//! The patch interpreter: an input stack walking the left document and an
//! output stack building the right one.
//!
//! Semantics follow `mendoza-js` (what Studio runs). Where it would silently
//! produce `undefined` or a corrupt value, this returns an [`Error`] instead.

use liberty_value::{MAX_DEPTH, Str, Value};
use smallvec::SmallVec;

use super::depth::{checked, left_bound, measure};
use super::input::Input;
use super::output::{Entry, Scratch};
use super::slice::Slice;
use crate::{Error, Op, Patch};

/// The `null` that `Blank` pushes.
static NULL: Value = Value::Null;

/// Output entries a valid result needs at most: the base entry, a result
/// root, and one per level below it.
const MAX_OUTPUT: usize = MAX_DEPTH + 2;

/// Applies `patch` to `left`, returning the right document. `left` is left
/// intact; the result shares every subtree the patch does not rebuild with
/// it (a reference-count bump each), as mendoza-js shares them by reference.
///
/// Complexity: O(P + W + Σ F·log F) time, for P patch operations, W values
/// written (patch values, and elements of slices shorter than 16; longer
/// slices of the left document cost O(1) each), and F the field count of
/// each object the patch enters by field index (its keys are ordered once)
/// or rebuilds. An empty patch returns `left` itself, shared.
///
/// The result nests at most `MAX_DEPTH` levels, or the patch fails with
/// [`Error::TooDeep`]; this assumes `left` does (every parsed document
/// does). Deviation: mendoza-js has no limit, and also accepts patches that
/// leave more than `MAX_DEPTH + 2` entries on the output stack.
pub fn apply_patch(left: &Value, patch: &Patch) -> Result<Value, Error> {
    let mut machine = Machine {
        input: SmallVec::new(),
        output: SmallVec::new(),
        scratch: Scratch::default(),
    };
    machine.input.push(Input::new(left, 0));
    machine.output.push(Entry::source(left, left_bound(0)));
    machine.run(patch)
}

struct Machine<'a> {
    /// Inline for patches nesting up to 8 levels: no allocation per apply.
    input: SmallVec<[Input<'a>; 8]>,
    output: SmallVec<[Entry<'a>; 8]>,
    scratch: Scratch,
}

impl<'a> Machine<'a> {
    fn run(&mut self, patch: &'a Patch) -> Result<Value, Error> {
        for op in patch.ops() {
            self.step(op)?;
        }
        let top = self.output.pop().ok_or(Error::EmptyOutputStack)?;
        let bound = top.bound;
        checked(top.finish(&mut self.scratch), bound)
    }

    fn step(&mut self, op: &'a Op) -> Result<(), Error> {
        match op {
            Op::Value(value) => self.push_value(value)?,
            Op::Copy => self.copy()?,
            Op::Blank => self.push_output(Entry::source(&NULL, 0))?,
            Op::ReturnIntoArray => self.return_into_array()?,
            Op::ReturnIntoObject(key) => self.return_into_object(key.clone(), None)?,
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
                self.push_output(Entry::source(&NULL, 0))?;
            }
            Op::PushElementCopy(index) => {
                self.push_element(*index)?;
                self.copy()?;
            }
            Op::PushElementBlank(index) => {
                self.push_element(*index)?;
                self.push_output(Entry::source(&NULL, 0))?;
            }
            Op::ReturnIntoObjectPop(key) => {
                self.return_into_object(key.clone(), None)?;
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
            // Pushing the value and returning it into the object below:
            // set it directly.
            Op::ObjectSetFieldValue { value, key } => {
                self.set_field(key.clone(), None, value.clone(), measure(value)?)?;
            }
            // `PushField`, `Copy`, `ReturnIntoObjectSameKey`, `Pop`.
            Op::ObjectCopyField(index) => self.object_copy_field(*index)?,
            Op::ObjectDeleteField(index) => self.object_delete_field(*index)?,
            Op::ArrayAppendValue(value) => self.array_append_value(value)?,
            Op::ArrayAppendSlice { left, right } => self.array_append_slice(*left, *right)?,
            Op::StringAppendString(s) => self.string_append_string(s)?,
            Op::StringAppendSlice { left, right } => self.string_append_slice(*left, *right)?,
        }
        Ok(())
    }

    fn top_input(&mut self) -> Result<&mut Input<'a>, Error> {
        self.input.last_mut().ok_or(Error::EmptyInputStack)
    }

    fn top_output(&mut self) -> Result<(&mut Entry<'a>, &mut Scratch), Error> {
        let top = self.output.last_mut().ok_or(Error::EmptyOutputStack)?;
        Ok((top, &mut self.scratch))
    }

    fn push_output(&mut self, entry: Entry<'a>) -> Result<(), Error> {
        if self.output.len() >= MAX_OUTPUT {
            return Err(Error::TooDeep { limit: MAX_DEPTH });
        }
        self.output.push(entry);
        Ok(())
    }

    fn push_value(&mut self, value: &'a Value) -> Result<(), Error> {
        let bound = measure(value)?;
        self.push_output(Entry::source(value, bound))
    }

    /// Pops the output value, leaving the entry it returns into on top.
    fn pop_output(&mut self) -> Result<(Value, usize), Error> {
        if self.output.len() < 2 {
            return Err(Error::EmptyOutputStack);
        }
        let entry = self.output.pop().ok_or(Error::EmptyOutputStack)?;
        let bound = entry.bound;
        Ok((entry.finish(&mut self.scratch), bound))
    }

    fn copy(&mut self) -> Result<(), Error> {
        let input = self.top_input()?;
        let entry = Entry::source(input.value, left_bound(input.depth));
        self.push_output(entry)
    }

    fn return_into_array(&mut self) -> Result<(), Error> {
        let (value, bound) = self.pop_output()?;
        let (top, scratch) = self.top_output()?;
        top.array(&mut scratch.items)?
            .push(value, &mut scratch.items);
        top.contain(bound);
        Ok(())
    }

    /// `position`: where `key` may sit in the output object (a hint).
    fn return_into_object(&mut self, key: Str, position: Option<usize>) -> Result<(), Error> {
        let (value, bound) = self.pop_output()?;
        self.set_field(key, position, value, bound)
    }

    fn return_into_object_same_key(&mut self) -> Result<(), Error> {
        let input = self.top_input()?;
        let key = input.key.ok_or(Error::MissingKey)?;
        let position = input.position;
        self.return_into_object(key.clone(), position)
    }

    /// Sets `key` of the top output object to `value`, which nests at most
    /// `bound` levels. `position`: where `key` may sit (a hint).
    fn set_field(
        &mut self,
        key: Str,
        position: Option<usize>,
        value: Value,
        bound: usize,
    ) -> Result<(), Error> {
        let (top, scratch) = self.top_output()?;
        top.object(&scratch.fields)?
            .set(key, position, value, &mut scratch.fields);
        top.contain(bound);
        Ok(())
    }

    fn push_field(&mut self, index: usize) -> Result<(), Error> {
        let input = self.top_input()?;
        let field = input.field(index)?;
        let child = input.child(field);
        self.input.push(child);
        Ok(())
    }

    fn push_element(&mut self, index: usize) -> Result<(), Error> {
        let input = self.top_input()?;
        let depth = input.depth + 1;
        let items = input.array()?;
        let value = items.get(index).ok_or(Error::IndexOutOfRange {
            index,
            len: items.len(),
        })?;
        self.input.push(Input::new(value, depth));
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

    fn object_copy_field(&mut self, index: usize) -> Result<(), Error> {
        let input = self.top_input()?;
        let depth = input.depth + 1;
        let field = input.field(index)?;
        let (key, value) = (field.key.clone(), field.value.clone());
        self.set_field(key, Some(field.position), value, left_bound(depth))
    }

    fn object_delete_field(&mut self, index: usize) -> Result<(), Error> {
        let key = self.top_input()?.field(index)?.key;
        let (top, scratch) = self.top_output()?;
        top.object(&scratch.fields)?
            .delete(key, &mut scratch.fields);
        Ok(())
    }

    fn array_append_value(&mut self, value: &Value) -> Result<(), Error> {
        let bound = measure(value)?;
        let (top, scratch) = self.top_output()?;
        top.array(&mut scratch.items)?
            .push(value.clone(), &mut scratch.items);
        top.contain(bound);
        Ok(())
    }

    fn array_append_slice(&mut self, left: usize, right: usize) -> Result<(), Error> {
        let input = self.top_input()?;
        let source = input.array()?;
        let slice = Slice::within(left, right, source.len())?;
        // The elements sit one level below the input array.
        let bound = left_bound(input.depth + 1);
        let (top, scratch) = self.top_output()?;
        top.array(&mut scratch.items)?
            .append(source, slice, &mut scratch.items)?;
        if !slice.is_empty() {
            top.contain(bound);
        }
        Ok(())
    }

    fn string_append_string(&mut self, s: &str) -> Result<(), Error> {
        let (top, scratch) = self.top_output()?;
        top.string(&mut scratch.text)?.push_str(s);
        Ok(())
    }

    fn string_append_slice(&mut self, left: usize, right: usize) -> Result<(), Error> {
        let source = self.top_input()?.string()?;
        let slice = Slice::within(left, right, source.len())?;
        // A byte index inside a character moves to the character's end, as
        // mendoza-js resolves it. Both stay within `source`, in order.
        let range = slice.range();
        let (start, end) = (
            source.ceil_char_boundary(range.start),
            source.ceil_char_boundary(range.end),
        );
        let text = source.get(start..end).ok_or(slice.out_of_range())?;
        let (top, scratch) = self.top_output()?;
        top.string(&mut scratch.text)?.push_str(text);
        Ok(())
    }
}
