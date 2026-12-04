//! Portable Text: `pt::text` (groq-js 03efc92 `src/evaluator/functions/pt.ts`
//! and `src/evaluator/pt.ts`) and the global constructor `pt()` (GROQ spec
//! §14 "Portable Text Extension"; groq-js has none).
//!
//! A *block* is what groq-js `blockText` accepts (`pt.ts:29-33`): an object
//! whose `_type` is a string and whose `children` is an array. Its text is the
//! concatenation of the `text` of every child with `_type == "span"` and a
//! string `text`.

use super::{Call, Library};
use crate::Error;
use crate::eval::Evaluator;
use crate::source::DocumentSource;
use crate::value::{Object, Value, scalar_values};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PtFunc {
    Text,
    Pt,
}

pub(crate) struct PtLib;

impl Library for PtLib {
    type Func = PtFunc;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        let [value] = call.args()?;
        let value = ev.eval(value, call.scope)?;
        Ok(match func {
            PtFunc::Text => {
                // Measured before it is built: a value may hold one block
                // many times, so its text can be far larger than the value.
                let mut bytes = 0_usize;
                if write_text(&value, &mut bytes) {
                    ev.work(bytes)?;
                    ev.text(bytes)?;
                }
                text(&value)
            }
            PtFunc::Pt => {
                // Checks every element of an array.
                ev.visit(value.as_array().map_or(1, <[Value]>::len))?;
                pt(value)
            }
        })
    }
}

/// `pt::text(value)` (groq-js `pt.ts:3-14`): the text of one block, or of the
/// blocks of an array — nested arrays flattened, non-blocks skipped — joined
/// with `"\n\n"`. Null when no block was found. `O(size of value)`.
pub(crate) fn text(value: &Value) -> Value {
    let mut text = String::new();
    if write_text(value, &mut text) {
        Value::from(text)
    } else {
        Value::Null
    }
}

/// Where [`write_text`] writes: the text itself, or only its length.
trait TextSink {
    fn push(&mut self, text: &str);
}

impl TextSink for String {
    fn push(&mut self, text: &str) {
        self.push_str(text);
    }
}

impl TextSink for usize {
    fn push(&mut self, text: &str) {
        *self += text.len();
    }
}

/// Writes the `pt::text` of `value` to `out`; whether it found a block
/// (else the result is null).
fn write_text(value: &Value, out: &mut impl TextSink) -> bool {
    match value {
        Value::Object(object) => match block_children(object) {
            Some(children) => {
                push_block_text(children, out);
                true
            }
            None => false,
        },
        Value::Array(items) => array_text(items, out, false),
        scalar_values!() => false,
    }
}

/// Global `pt(value)` (spec §14 `global_pt`): `value` itself when it is a
/// block or an array of blocks, else null. `unverified:` the spec leaves
/// "valid Portable Text block" open; this uses the block test of `pt::text`,
/// and an empty array counts as an array of blocks. `O(len)`.
pub(crate) fn pt(value: Value) -> Value {
    let valid = match &value {
        Value::Object(object) => is_block(object),
        Value::Array(items) => items
            .iter()
            .all(|item| item.as_object().is_some_and(is_block)),
        scalar_values!() => false,
    };
    if valid { value } else { Value::Null }
}

/// Appends the text of every block in `items` (depth-first) to `out`, each
/// after a `"\n\n"` unless it is the first; returns whether any was found
/// (groq-js `arrayText` + `join`, without the intermediate list).
fn array_text(items: &[Value], out: &mut impl TextSink, mut found: bool) -> bool {
    for item in items {
        match item {
            Value::Array(nested) => found = array_text(nested, out, found),
            Value::Object(object) => {
                if let Some(children) = block_children(object) {
                    if found {
                        out.push("\n\n");
                    }
                    push_block_text(children, out);
                    found = true;
                }
            }
            scalar_values!() => {}
        }
    }
    found
}

/// The children of a block: an object with a string `_type` and an array
/// `children`.
fn block_children(object: &Object) -> Option<&[Value]> {
    match (object.get("_type"), object.get("children")) {
        (Some(Value::String(_)), Some(children)) => children.as_array(),
        _ => None,
    }
}

fn is_block(object: &Object) -> bool {
    block_children(object).is_some()
}

/// Appends the span text of a block's `children` to `out`.
fn push_block_text(children: &[Value], out: &mut impl TextSink) {
    for child in children {
        let Some(child) = child.as_object() else {
            continue;
        };
        if let (Some(Value::String(kind)), Some(Value::String(text))) =
            (child.get("_type"), child.get("text"))
            && &**kind == "span"
        {
            out.push(text);
        }
    }
}
