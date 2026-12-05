//! Operations to wire array, and operation equality (equal wire forms).

use liberty_value::{Array, Value};
use serde::Serialize;
use serde::ser::{SerializeSeq, Serializer};

use crate::Op;
use crate::op::WriteParams;

/// One item of the flat wire array, borrowed from an operation.
#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Item<'a> {
    Uint(u64),
    Str(&'a str),
    Json(&'a Value),
}

impl Item<'_> {
    pub(super) fn to_value(&self) -> Value {
        match self {
            #[expect(
                clippy::cast_precision_loss,
                reason = "indices of real patches are far below 2^53; the wire is JSON numbers"
            )]
            Item::Uint(n) => Value::Number(*n as f64),
            Item::Str(s) => Value::from(*s),
            Item::Json(v) => (*v).clone(),
        }
    }

    /// Same item: values compare as JSON ([`Value::same_as`]).
    fn same_as(&self, other: &Item<'_>) -> bool {
        match (self, other) {
            (Item::Uint(a), Item::Uint(b)) => a == b,
            (Item::Str(a), Item::Str(b)) => a == b,
            (Item::Json(a), Item::Json(b)) => a.same_as(b),
            _ => false,
        }
    }
}

/// Calls `emit` with every wire item of `op`, opcode first.
pub(super) fn items<'a, E>(
    op: &'a Op,
    mut emit: impl FnMut(Item<'a>) -> Result<(), E>,
) -> Result<(), E> {
    emit(Item::Uint(u64::from(op.opcode())))?;
    op.write(&mut Emit(emit))
}

/// Parameters as wire items, handed to a callback.
struct Emit<F>(F);

impl<'a, E, F: FnMut(Item<'a>) -> Result<(), E>> WriteParams<'a> for Emit<F> {
    type Error = E;

    fn value(&mut self, value: &'a Value) -> Result<(), E> {
        (self.0)(Item::Json(value))
    }

    fn string(&mut self, text: &'a str) -> Result<(), E> {
        (self.0)(Item::Str(text))
    }

    fn uint(&mut self, n: &'a usize) -> Result<(), E> {
        (self.0)(Item::Uint(*n as u64))
    }
}

/// Encodes operations as a wire array. O(ops); values are shared, not
/// copied.
pub(crate) fn encode(ops: &[Op]) -> Array {
    let mut out = Array::builder();
    for op in ops {
        let infallible: Result<(), std::convert::Infallible> = items(op, |item| {
            out.push(item.to_value());
            Ok(())
        });
        let Ok(()) = infallible;
    }
    out.build()
}

/// Streams operations into a serializer as one flat sequence.
pub(super) fn serialize<S: Serializer>(ops: &[Op], serializer: S) -> Result<S::Ok, S::Error> {
    let mut seq = serializer.serialize_seq(None)?;
    for op in ops {
        items(op, |item| seq.serialize_element(&item))?;
    }
    seq.end()
}

/// Two operations are equal when their wire forms are: same opcode, same
/// parameters, values equal as JSON ([`Value::same_as`]: key order and the
/// sign of zero do not count, as they do not in the JSON text).
impl PartialEq for Op {
    fn eq(&self, other: &Self) -> bool {
        let (Ok(mine), Ok(theirs)) = (wire_items(self), wire_items(other)) else {
            return false;
        };
        mine.iter().zip(&theirs).all(|pair| match pair {
            (Some(a), Some(b)) => a.same_as(b),
            (None, None) => true,
            _ => false,
        })
    }
}

/// The wire items of `op`: an operation has at most three. A fourth would
/// be a bug in [`items`]; it is an error, which makes operations unequal.
fn wire_items(op: &Op) -> Result<[Option<Item<'_>>; 3], ()> {
    let mut found: [Option<Item<'_>>; 3] = [None, None, None];
    let mut next = found.iter_mut();
    items(op, |item| {
        *next.next().ok_or(())? = Some(item);
        Ok(())
    })?;
    Ok(found)
}
