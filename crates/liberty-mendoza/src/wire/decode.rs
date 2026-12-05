//! Wire array to operations.
//!
//! Integers are accepted as JSON integers or as integral, non-negative floats
//! (the Go reader parses every number as `float64`; here every number is a
//! double already). Values and strings are shared with the wire array (a
//! reference-count bump), not copied.

use liberty_value::{Str, Value};

use crate::op::{OpKind, ReadParams};
use crate::{Error, Op};

/// Decodes the items of a wire array into operations. O(items).
pub(crate) fn decode<'a>(items: impl IntoIterator<Item = &'a Value>) -> Result<Vec<Op>, Error> {
    let items = items.into_iter();
    // Every operation takes at least one item: an upper bound.
    let mut ops = Vec::with_capacity(items.size_hint().0);
    let mut items = items;
    while let Some(first) = items.next() {
        let op = as_uint(first)
            .and_then(|n| u8::try_from(n).ok())
            .and_then(OpKind::from_opcode)
            .ok_or_else(|| Error::UnknownOpcode(first.to_json_string()))?;
        ops.push(Op::read(
            op,
            &mut Reader {
                items: &mut items,
                op,
            },
        )?);
    }
    Ok(ops)
}

/// The parameters of one operation, read from the rest of the wire array.
struct Reader<'r, I> {
    items: &'r mut I,
    /// The operation being read, for errors.
    op: OpKind,
}

impl<'a, I: Iterator<Item = &'a Value>> Reader<'_, I> {
    fn next(&mut self) -> Result<&'a Value, Error> {
        self.items
            .next()
            .ok_or(Error::MissingParameter { op: self.op })
    }
}

impl<'a, I: Iterator<Item = &'a Value>> ReadParams for Reader<'_, I> {
    fn value(&mut self) -> Result<Value, Error> {
        self.next().cloned()
    }

    fn uint(&mut self) -> Result<usize, Error> {
        let value = self.next()?;
        as_uint(value)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| Error::ExpectedUint {
                op: self.op,
                found: value.to_json_string(),
            })
    }

    fn string(&mut self) -> Result<Str, Error> {
        match self.next()? {
            Value::String(s) => Ok(s.clone()),
            other => Err(Error::ExpectedString {
                op: self.op,
                found: other.to_json_string(),
            }),
        }
    }
}

/// A non-negative integral number below 2^64.
fn as_uint(value: &Value) -> Option<u64> {
    let f = value.as_f64()?;
    // 2^64 as f64; `as` saturates, so the range check keeps the cast exact.
    let in_range = (0.0..18_446_744_073_709_551_616.0).contains(&f);
    if in_range && f.fract() == 0.0 {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "f is integral and within u64 range, checked above"
        )]
        let u = f as u64;
        Some(u)
    } else {
        None
    }
}
