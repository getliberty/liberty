//! `insert`: adds items before, after or instead of anchored elements.

use liberty_value::{Array, Value};

use crate::context::Context;
use crate::error::Fault;
use crate::jsnum;
use crate::matcher::expression::expand_range;
use crate::ops::indices::{remove_indices, targets_to_indices};
use crate::patch::InsertPosition;
use crate::path::Expr;

pub(crate) fn apply(
    targets: &[Expr],
    value: Value,
    position: InsertPosition,
    new_items: &[Value],
    ctx: &mut Context,
) -> Result<Value, Fault> {
    let Value::Array(items) = value else {
        // Anchors only exist in arrays.
        return Ok(value);
    };
    let len = items.len();
    let result = match position {
        InsertPosition::Before => {
            let pos = min_index(targets, len, ctx)?;
            insert_at(&items, Some(pos), new_items, ctx)?
        }
        InsertPosition::After => {
            let pos = max_index(targets, len, ctx)?;
            insert_at(&items, Some(pos + 1.0), new_items, ctx)?
        }
        InsertPosition::Replace => {
            // Like the original, this only handles one contiguous range.
            let indices = targets_to_indices(targets, Some(len), ctx, true)?;
            let kept = remove_indices(items, &indices, ctx)?;
            insert_at(&kept, indices.first().copied(), new_items, ctx)?
        }
    };
    Ok(Value::Array(result))
}

fn ranges(targets: &[Expr]) -> impl Iterator<Item = &crate::path::Range> {
    targets.iter().filter_map(|t| match t {
        Expr::Range(range) => Some(range),
        Expr::Attribute(_)
        | Expr::SelfRef
        | Expr::Index(_)
        | Expr::Union(_)
        | Expr::Path(_)
        | Expr::Recursive(_)
        | Expr::Constraint(_) => None,
    })
}

/// The lowest anchored index; ranges count with their start even when
/// they are empty.
fn min_index(targets: &[Expr], len: usize, ctx: &mut Context) -> Result<f64, Fault> {
    let mut result = targets_to_indices(targets, Some(len), ctx, true)?
        .first()
        .copied()
        .unwrap_or(0.0);
    for range in ranges(targets) {
        let (start, _, _) = expand_range(range, Some(len))?;
        if start < result {
            result = start;
        }
    }
    Ok(result)
}

/// The highest anchored index; ranges count with their (exclusive) end.
fn max_index(targets: &[Expr], len: usize, ctx: &mut Context) -> Result<f64, Fault> {
    let mut result = targets_to_indices(targets, Some(len), ctx, true)?
        .last()
        .copied()
        .unwrap_or(0.0);
    for range in ranges(targets) {
        let (_, end, _) = expand_range(range, Some(len))?;
        if end > result {
            result = end;
        }
    }
    Ok(result)
}

/// `items.slice(0, pos).concat(new, items.slice(pos))` with JavaScript's
/// slice rules (negative positions count from the end, `undefined` means
/// "unbounded"): `items[..head_end] ++ new_items ++ items[tail_start..]`.
/// The two slices normally meet; with an undefined position (`replace` on
/// an empty range) they overlap and the overlap appears twice, as in the
/// original. Built with [`Array::builder`], so both slices keep sharing
/// the original's storage: O(new items + views), not O(n). The builder's
/// counted work (a flattening copies n) is charged to the budget.
fn insert_at(
    items: &Array,
    pos: Option<f64>,
    new_items: &[Value],
    ctx: &mut Context,
) -> Result<Array, Fault> {
    let len = items.len();
    let head_end = jsnum::slice_position(pos, len, len);
    let tail_start = jsnum::slice_position(pos, len, 0);
    let mut result = Array::builder();
    result.append_slice(items, 0..head_end)?;
    for item in new_items {
        result.push(item.clone());
    }
    result.append_slice(items, tail_start..len)?;
    let (array, report) = result.build_with_report();
    ctx.charge(report.work)?;
    Ok(array)
}
