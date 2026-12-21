//! Positional access: `[n]` and slices with a negative bound (groq-js
//! `evaluate.ts` `AccessElement`, `Slice`). A non-negative index on a
//! streamed base stops the stream at the element; a negative index or bound
//! needs the length, so the base is materialised (O(n)).

use super::traverse::{link, stream};
use crate::Error;
use crate::eval::pushdown::{PushedScan, slice};
use crate::eval::{Consumer, Evaluator, Flow, Scope};
use crate::ir::{NestedElement, Node, NodeKind, node_kinds};
use crate::pipe::leading;
use crate::source::DocumentSource;
use crate::value::Value;

/// `base[index]` (groq-js `AccessElement`): a negative index counts from
/// the end; out of range or not an array is null. A non-negative index on
/// a streamed base stops the stream at the element: O(index).
/// [`NestedElement::First`] makes an array of arrays yield its first
/// element (O(n) to check).
pub(crate) fn element<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    base: &Node,
    index: i64,
    nested: NestedElement,
    this: &Value,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    // A non-negative index on a streamed base: the position to stop at.
    let index_of = usize::try_from(index)
        .ok()
        .filter(|_| nested == NestedElement::Index);
    let pushed = index_of.and_then(|_| PushedScan::of(base));
    let streamed = index_of.filter(|_| pushed.is_some() || streams(base));
    let Some(target) = streamed else {
        let Value::Array(items) = array_to(ev, base, index_of, this, scope)? else {
            return Ok(Value::Null);
        };
        let resolved = position(&items, index, nested);
        // A negative position (index before the start) is out of range.
        let found = (0..length(&items))
            .contains(&resolved)
            .then(|| items[to_index(resolved)].clone());
        return Ok(found.unwrap_or(Value::Null));
    };
    let mut found = Value::Null;
    let mut take = |position: usize, item: Value| {
        if position != target {
            return Flow::Continue(());
        }
        found = item;
        Flow::Break(())
    };
    if let Some(scan) = pushed {
        // A source that applied the slice sends only the element.
        let slice = slice(target, target.saturating_add(1));
        scan.stream(ev, slice, scope, &mut |_, item, position| {
            Ok(take(position, item))
        })?;
    } else {
        let mut position = 0;
        let mut sink = |_: &mut Evaluator<'_, S>, item| {
            let flow = take(position, item);
            position += 1;
            Ok(flow)
        };
        stream(ev, base, this, scope, &mut sink, Consumer::MayStop)?;
    }
    Ok(found)
}

/// The value of `base`, a chain link read at `index` only (`None`: anywhere):
/// an `order()` finds no more than the elements up to it.
fn array_to<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    base: &Node,
    index: Option<usize>,
    this: &Value,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    if let Some(index) = index
        && let Some(ordered) = leading(ev, base, index.saturating_add(1), scope)?
    {
        // The step `link` takes.
        ev.tick()?;
        return Ok(ordered);
    }
    link(ev, base, this, scope)
}

/// The position `[index]` reads in `items`: from the end when negative.
/// Only [`NestedElement::First`] looks at the elements (O(n), stopping at
/// the first non-array); [`NestedElement::Index`] never does, so GROQ 1.x
/// pays nothing for the legacy rule: O(1).
pub(crate) fn position(items: &[Value], index: i64, nested: NestedElement) -> i64 {
    match nested {
        NestedElement::First if is_array_of_arrays(items) => 0,
        NestedElement::Index | NestedElement::First if index < 0 => {
            length(items).saturating_add(index)
        }
        NestedElement::Index | NestedElement::First => index,
    }
}

/// Clamped `(from, to)` slice bounds for an array of `len` elements, resolving
/// negative bounds relative to `len` (`from <= to <= len`).
pub(crate) fn slice_bounds(items: &[Value], start: i64, end: i64) -> (usize, usize) {
    let len = length(items);
    let clamp = |bound: i64| {
        let absolute = if bound < 0 {
            len.saturating_add(bound)
        } else {
            bound
        };
        absolute.clamp(0, len)
    };
    let (from, to) = (clamp(start), clamp(end));
    match (usize::try_from(from), usize::try_from(to)) {
        (Ok(from), Ok(to)) if from < to => (from, to),
        _ => (0, 0),
    }
}

/// Whether `items` is non-empty and holds only arrays.
fn is_array_of_arrays(items: &[Value]) -> bool {
    !items.is_empty() && items.iter().all(|item| matches!(item, Value::Array(_)))
}

/// `base[start..end]` with a negative bound (groq-js `Slice`): needs the
/// length, so the base is materialised. Bounds are clamped to the array.
pub(crate) fn slice_negative<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    base: &Node,
    start: i64,
    end: i64,
    this: &Value,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    let Value::Array(items) = link(ev, base, this, scope)? else {
        return Ok(Value::Null);
    };
    let (from, to) = slice_bounds(&items, start, end);
    let selected = &items[from..to];
    // Copied: a step and an output per element.
    ev.visit(selected.len())?;
    ev.output(selected.len())?;
    Ok(Value::array(selected))
}

/// Whether `node` produces its elements by streaming (so `[n]` should stop
/// the stream rather than materialise it).
pub(crate) fn streams(node: &Node) -> bool {
    match &node.kind {
        NodeKind::Everything
        | NodeKind::Filter { .. }
        | NodeKind::Indexed { .. }
        | NodeKind::Map { .. }
        | NodeKind::FlatMap { .. } => true,
        NodeKind::ArrayCoerce(base) => streams(base),
        NodeKind::Slice { base, start, end } => *start >= 0 && *end >= 0 && streams(base),
        node_kinds!(
            whole,
            NodeKind::AttributeAccess { .. },
            NodeKind::ElementAccess { .. },
            NodeKind::Projection { .. },
            NodeKind::Shared { .. },
            NodeKind::Invariant { .. },
        ) => false,
    }
}

/// The length of `items` as an index type (a slice never holds more than
/// `isize::MAX` elements, so the conversion is exact).
#[expect(
    clippy::cast_possible_wrap,
    reason = "a slice holds at most `isize::MAX` elements"
)]
fn length(items: &[Value]) -> i64 {
    items.len() as i64
}

/// A position already checked to lie in `0..length(items)` as an index.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "callers check `0 <= position < items.len()`, so it fits a usize"
)]
fn to_index(position: i64) -> usize {
    position as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested() -> Vec<Value> {
        vec![Value::array(Vec::new()), Value::array(vec![Value::Null])]
    }

    #[test]
    fn modern_index_reads_its_position_in_an_array_of_arrays() {
        assert_eq!(position(&nested(), 1, NestedElement::Index), 1);
        assert_eq!(position(&nested(), -1, NestedElement::Index), 1);
    }

    #[test]
    fn legacy_first_reads_the_first_of_an_array_of_arrays_only() {
        assert_eq!(position(&nested(), 1, NestedElement::First), 0);
        let flat = [Value::Null, Value::Null];
        assert_eq!(position(&flat, 1, NestedElement::First), 1);
        assert_eq!(position(&flat, -1, NestedElement::First), 1);
        assert_eq!(position(&[], 1, NestedElement::First), 1);
    }
}
