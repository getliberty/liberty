//! The `array::` namespace, ported from groq-js 03efc92
//! `src/evaluator/functions/array.ts`. A non-array argument (or a non-string
//! separator for `join`) makes the result null.

use std::collections::HashSet;

use super::{Call, Library};
use crate::Error;
use crate::eval::{Consumer, Evaluator, Flow, probe_bytes, text_bytes};
use crate::semantics::EqKey;
use crate::source::DocumentSource;
use liberty_value::NumberText;

use crate::value::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArrayFunc {
    Join,
    Compact,
    Unique,
    Intersects,
}

pub(crate) struct ArrayLib;

impl Library for ArrayLib {
    type Func = ArrayFunc;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        match func {
            ArrayFunc::Join => {
                let [array, separator] = call.args()?;
                let array = ev.eval(array, call.scope)?;
                let separator = ev.eval(separator, call.scope)?;
                let Some(bounds) = joined_bounds(&array, &separator) else {
                    return Ok(Value::Null);
                };
                ev.visit(element_count(&array))?;
                ev.work(bounds.budget)?;
                ev.text(bounds.budget)?;
                Ok(join_bounded(&array, &separator, bounds.capacity))
            }
            ArrayFunc::Intersects => {
                let [left, right] = call.args()?;
                let left = ev.eval(left, call.scope)?;
                let right = ev.eval(right, call.scope)?;
                ev.visit(element_count(&left) + element_count(&right))?;
                intersects(&left, &right, |item| ev.read(probe_bytes(text_bytes(item))))
            }
            ArrayFunc::Compact => compact(call, ev),
            ArrayFunc::Unique => unique(call, ev),
        }
    }
}

/// `array::compact(a)`: `a` without its nulls, streamed.
fn compact<S: DocumentSource + ?Sized>(
    call: &Call<'_, '_>,
    ev: &mut Evaluator<'_, S>,
) -> Result<Value, Error> {
    let [array] = call.args()?;
    let mut kept = Vec::new();
    let mut keep = |ev: &mut Evaluator<'_, S>, item: Value| {
        ev.visit(1)?;
        if !item.is_null() {
            ev.output(1)?;
            kept.push(item);
        }
        Ok(Flow::Continue(()))
    };
    let is_array = ev.each(array, call.scope, &mut keep, Consumer::Whole)?;
    Ok(if is_array {
        Value::array(kept)
    } else {
        Value::Null
    })
}

/// `array::unique(a)`: `a` without repeated primitives.
fn unique<S: DocumentSource + ?Sized>(
    call: &Call<'_, '_>,
    ev: &mut Evaluator<'_, S>,
) -> Result<Value, Error> {
    let [array] = call.args()?;
    let array = ev.eval(array, call.scope)?;
    let Some(items) = array.as_array() else {
        return Ok(Value::Null);
    };
    ev.visit(items.len())?;
    // Keep the first of each group of equal primitives and every
    // non-primitive, in order (see [`EqKey`]; groq-js
    // `array.ts:46-63` keys a JavaScript `Set`; unlike it, `null`
    // and datetimes are deduplicated by `==` as well, as the suite
    // expects `unique([null, null])` to be `[null]`; `unverified:`
    // for datetimes, which groq-js compares by object identity).
    // The output budget is charged per kept item, so the limit
    // trips before the result is allocated; the text each
    // probe reads before it hashes (SEC-15, C2). `O(n + Σ|text|)`
    // expected.
    let mut seen = HashSet::with_capacity(items.len());
    let mut kept = Vec::new();
    for item in items {
        ev.read(probe_bytes(text_bytes(item)))?;
        if EqKey::of(item).is_none_or(|key| seen.insert(key)) {
            ev.output(1)?;
            kept.push(item.clone());
        }
    }
    Ok(Value::array(kept))
}

/// Upper bound on bytes a finite JavaScript number formats to
/// (`-0.0000012345678901234567` is 25 bytes; 32 leaves headroom).
const MAX_NUMBER_TEXT: usize = 32;

/// Initial capacity hint per number in [`join_bounded`]: covers typical
/// integers and decimals without reallocating while avoiding 3× over-allocation
/// (which crosses the 16 KiB large-allocator threshold on 1k-number arrays).
const INITIAL_NUMBER_TEXT: usize = 12;

/// Pre-scanned byte sizes for [`join_bounded`].
struct JoinBounds {
    /// Conservative upper bound charged to the work and text budgets.
    budget: usize,
    /// Tight initial capacity for the output buffer (exact for strings,
    /// booleans and datetimes).
    capacity: usize,
}

/// Computes budget and initial buffer capacity from lengths only
/// (`O(elements)`, no formatting); `None` when [`join_bounded`] yields null.
fn joined_bounds(array: &Value, separator: &Value) -> Option<JoinBounds> {
    let (Some(items), Some(separator)) = (array.as_array(), separator.as_str()) else {
        return None;
    };
    let sep_bytes = separator
        .len()
        .saturating_mul(items.len().saturating_sub(1));
    let mut budget = sep_bytes;
    let mut capacity = sep_bytes;
    for item in items {
        let (max_len, cap_len) = match item {
            Value::String(text) => (text.len(), text.len()),
            Value::Number(_) => (MAX_NUMBER_TEXT, INITIAL_NUMBER_TEXT),
            Value::Bool(b) => {
                let len = if *b { 4 } else { 5 };
                (len, len)
            }
            Value::DateTime(instant) => {
                let len = instant.rfc3339_len();
                (len, len)
            }
            Value::Null | Value::Array(_) | Value::Object(_) | Value::Path(_) => return None,
        };
        budget = budget.saturating_add(max_len);
        capacity = capacity.saturating_add(cap_len);
    }
    Some(JoinBounds { budget, capacity })
}

/// The elements of an array, else 0.
fn element_count(value: &Value) -> usize {
    value.as_array().map_or(0, <[Value]>::len)
}

/// `array::join(array, sep)` (groq-js `array.ts:8-37`): numbers, strings,
/// booleans and datetimes formatted as JavaScript's `${elem}` does; any
/// other element makes the result null. `O(total length)`.
#[cfg(test)]
pub(crate) fn join(array: &Value, separator: &Value) -> Value {
    match joined_bounds(array, separator) {
        Some(bounds) => join_bounded(array, separator, bounds.capacity),
        None => Value::Null,
    }
}

/// [`join`] with a pre-computed initial capacity: pre-sizes one output buffer
/// and formats numbers and datetimes into stack buffers with zero per-element
/// allocations (`O(total length)`).
fn join_bounded(array: &Value, separator: &Value, capacity: usize) -> Value {
    let (Some(items), Some(separator)) = (array.as_array(), separator.as_str()) else {
        return Value::Null;
    };
    let mut joined = String::with_capacity(capacity);
    let mut number = NumberText::new();
    let mut datetime = [0_u8; 24];
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            joined.push_str(separator);
        }
        match item {
            Value::String(text) => joined.push_str(text),
            Value::Number(n) => joined.push_str(number.string(*n)),
            Value::Bool(b) => joined.push_str(if *b { "true" } else { "false" }),
            // `DateTime.toString` is `formatRFC3339` (groq-js `utils.ts:88`),
            // which is our `format_rfc3339` / `Display`.
            Value::DateTime(instant) => joined.push_str(instant.format_rfc3339(&mut datetime)),
            Value::Null | Value::Array(_) | Value::Object(_) | Value::Path(_) => {
                return Value::Null;
            }
        }
    }
    Value::from(joined)
}

/// `array::intersects(a, b)` (groq-js `array.ts:65-84`): whether some element
/// of `a` equals (GROQ `==`, `equality.ts`) some element of `b`. Arrays and
/// objects equal nothing, so only primitives can match.
///
/// groq-js compares every pair (`O(n·m)`); this hashes the primitives of `b`
/// once and probes with `a`: `O(n + m + Σ|text|)` expected time, `O(m)`
/// space. `read` is told each element before it is hashed, and may stop
/// the work (the evaluator's step budget and deadline).
pub(crate) fn intersects<E>(
    left: &Value,
    right: &Value,
    mut read: impl FnMut(&Value) -> Result<(), E>,
) -> Result<Value, E> {
    let (Some(left), Some(right)) = (left.as_array(), right.as_array()) else {
        return Ok(Value::Null);
    };
    let mut keys = HashSet::with_capacity(right.len());
    for item in right {
        read(item)?;
        if let Some(key) = EqKey::of(item) {
            keys.insert(key);
        }
    }
    for item in left {
        read(item)?;
        if EqKey::of(item).is_some_and(|key| keys.contains(&key)) {
            return Ok(Value::Bool(true));
        }
    }
    Ok(Value::Bool(false))
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::{intersects, join};
    use crate::value::{DateTime, Value};

    fn datetime(text: &str) -> Value {
        DateTime::parse(text).map_or(Value::Null, Value::from)
    }

    #[test]
    fn join_formats_like_javascript() {
        let items = Value::array(vec![
            Value::from("a"),
            Value::from(1e21),
            Value::from(0.1),
            Value::from(false),
            datetime("2020-01-01T12:00:00.5Z"),
            datetime("2020-01-01T12:00:00Z"),
        ]);
        assert_eq!(
            join(&items, &Value::from("|")),
            Value::from("a|1e+21|0.1|false|2020-01-01T12:00:00.500Z|2020-01-01T12:00:00Z")
        );
        let path = Value::array(vec![Value::path("a")]);
        assert_eq!(join(&path, &Value::from(",")), Value::Null);
    }

    #[test]
    fn intersects_matches_datetimes_as_instants() {
        let left = Value::array(vec![datetime("2020-01-01T13:00:00+01:00")]);
        let right = Value::array(vec![
            Value::from("2020-01-01T12:00:00Z"),
            datetime("2020-01-01T12:00:00Z"),
        ]);
        assert_eq!(
            intersects(&left, &right, |_| Ok::<_, Infallible>(())),
            Ok(Value::Bool(true))
        );
        let strings = Value::array(vec![Value::from("2020-01-01T12:00:00Z")]);
        assert_eq!(
            intersects(&left, &strings, |_| Ok::<_, Infallible>(())),
            Ok(Value::Bool(false))
        );
    }
}
