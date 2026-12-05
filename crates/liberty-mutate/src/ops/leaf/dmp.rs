//! `diffMatchPatch`: applies diff-match-patch patch text to strings.
//!
//! Port of `DiffMatchPatch` from `@sanity/mutator` (MIT, see
//! `THIRD-PARTY-NOTICES`).

use liberty_value::{Str, Value};

use super::rewrite::{Unreached, rewrite_leaves};
use crate::context::Context;
use crate::dmp::{DmpPatch, apply_patches};
use crate::error::Fault;
use crate::path::Expr;

/// Non-strings are left alone (and their container is not copied); a
/// missing attribute is an error.
pub(crate) fn apply(
    targets: &[Expr],
    value: Value,
    patches: &[DmpPatch],
    ctx: &mut Context,
) -> Result<Value, Fault> {
    rewrite_leaves(targets, value, Unreached::Refuse, ctx, |leaf, _| {
        Ok(leaf.as_str().map(|text| patched(text, patches)))
    })
}

fn patched(text: &str, patches: &[DmpPatch]) -> Value {
    Value::String(Str::from(apply_patches(patches, text)))
}
