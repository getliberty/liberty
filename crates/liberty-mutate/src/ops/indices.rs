//! Array index targets (`targetsToIndicies` in `@sanity/mutator`, MIT,
//! see `THIRD-PARTY-NOTICES`) and editing arrays at many indices.

use liberty_value::{Array, Value};

use crate::context::Context;
use crate::error::Fault;
use crate::jsnum;
use crate::matcher::expression::{is_index_reference, to_indices};
use crate::path::Expr;

/// Arrays up to this length are edited through `Array::get_mut` whatever
/// the number of edits: `liberty-value` copies a short shared array whole
/// on its first edit, so there is nothing to prepare.
const SHORT: usize = 64;

/// Every index the index and range targets refer to, sorted.
pub(crate) fn targets_to_indices(
    targets: &[Expr],
    len: Option<usize>,
    ctx: &mut Context,
    grow: bool,
) -> Result<Vec<f64>, Fault> {
    let mut indices = Vec::new();
    for target in targets.iter().filter(|t| is_index_reference(t)) {
        indices.extend(to_indices(target, len, ctx, grow)?);
    }
    indices.sort_by(f64::total_cmp);
    Ok(indices)
}

pub(crate) fn array_len(value: &Value) -> Option<usize> {
    value.as_array().map(Array::len)
}

/// Readies `items` for `edits` calls of `Array::get_mut` in a row.
///
/// On a long array another version shares, each `get_mut` isolates the
/// element into a chunk of its own: O(views) and an allocation per edit,
/// which keeps a few edits of a large array cheap (the rest stays shared).
/// When the edits cover a sixteenth of the array or more, one flat copy
/// (O(n) reference-count bumps, one allocation) is cheaper than isolating
/// each, so the array is copied here first. An array owned alone pays the
/// same O(n) copy; the walk visits those `edits` elements anyway, so it is
/// a constant factor on work already done.
///
/// Charged to the work budget: the copy costs n units; otherwise each edit
/// of a long array costs n / 16 units, the amortised bound
/// `Array::splice` documents for isolations (more than 32 views flatten
/// the array). Short arrays cost nothing extra: their copy is O(64).
pub(crate) fn prepare_edits(
    items: &mut Array,
    edits: usize,
    ctx: &mut Context,
) -> Result<(), Fault> {
    let len = items.len();
    if len <= SHORT {
        return Ok(());
    }
    if edits > 1 && edits.saturating_mul(16) >= len {
        ctx.charge(len)?;
        *items = items.iter().cloned().collect();
        return Ok(());
    }
    ctx.charge(edits.saturating_mul(len / 16))
}

/// `items` without the elements at `indices` (sorted, as
/// [`targets_to_indices`] returns them). Untouched runs keep sharing the
/// original's storage: O(removed + views), not O(n); the builder's counted
/// work (a flattening copies n) is charged. Returns `items` itself when
/// no index is in range.
pub(crate) fn remove_indices(
    items: Array,
    indices: &[f64],
    ctx: &mut Context,
) -> Result<Array, Fault> {
    let len = items.len();
    let mut slots = indices
        .iter()
        .filter_map(|&i| jsnum::slot(i, len))
        .peekable();
    if slots.peek().is_none() {
        return Ok(items);
    }
    let mut kept = Array::builder();
    let mut from = 0;
    for slot in slots {
        // Sorted, so a slot below `from` is a repeat (`-0` and `0`).
        if slot >= from {
            kept.append_slice(&items, from..slot)?;
            from = slot + 1;
        }
    }
    kept.append_slice(&items, from..len)?;
    let (array, report) = kept.build_with_report();
    ctx.charge(report.work)?;
    Ok(array)
}

/// Remembers which array slots an operation already changed, so that under
/// [`crate::Semantics::ContentLake`] a slot several targets reach changes
/// once. Under [`crate::Semantics::MutatorJs`] every visit counts.
pub(crate) struct Visited(Option<Vec<bool>>);

impl Visited {
    pub(crate) fn new(len: Option<usize>, ctx: &Context) -> Self {
        Self(len.filter(|_| ctx.distinct()).map(|len| vec![false; len]))
    }

    /// The slot index `i` addresses in an array of `len`, unless it was
    /// visited before.
    pub(crate) fn first_visit(&mut self, i: f64, len: usize) -> Option<usize> {
        let slot = jsnum::slot(i, len)?;
        match &mut self.0 {
            None => Some(slot),
            Some(seen) => match seen.get_mut(slot) {
                Some(seen) if !*seen => {
                    *seen = true;
                    Some(slot)
                }
                Some(_) | None => None,
            },
        }
    }
}
