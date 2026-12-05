//! `inc` and `dec`: add to numbers (`dec` adds the negated amount).
//!
//! Port of `IncPatch` from `@sanity/mutator` (MIT, see
//! `THIRD-PARTY-NOTICES`).

use liberty_value::Value;

use super::rewrite::{Unreached, rewrite_leaves};
use crate::context::Context;
use crate::error::{ApplyFault, Fault};
use crate::jsnum;
use crate::path::Expr;

/// Non-numbers are left alone (and their container is not copied). A
/// result that is not a finite number becomes `null` under
/// [`crate::Semantics::MutatorJs`] (what `JSON.stringify` makes of it) and
/// is an error under [`crate::Semantics::ContentLake`].
pub(crate) fn apply(
    targets: &[Expr],
    value: Value,
    delta: f64,
    ctx: &mut Context,
) -> Result<Value, Fault> {
    rewrite_leaves(targets, value, Unreached::Skip, ctx, |leaf, ctx| {
        leaf.as_f64()
            .map(|current| sum(current, delta, ctx))
            .transpose()
    })
}

fn sum(current: f64, delta: f64, ctx: &Context) -> Result<Value, Fault> {
    let sum = current + delta;
    if !sum.is_finite() && ctx.semantics.refuses_inc_overflow() {
        return Err(ApplyFault::NotFinite { current, delta }.into());
    }
    Ok(jsnum::to_value(sum))
}
