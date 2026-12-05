//! The one walk of the leaf operations: every leaf the targets reach,
//! rewritten in place, each array slot once.

use liberty_value::Value;

use crate::context::Context;
use crate::error::{ApplyFault, Fault};
use crate::matcher::expression::{OpTarget, op_target, to_indices};
use crate::matcher::probe::{Container, container};
use crate::ops::indices::{Visited, array_len, prepare_edits};
use crate::path::{Expr, to_path};

/// What a leaf operation makes of a target that reaches no leaf.
#[derive(Debug, Clone, Copy)]
pub(super) enum Unreached {
    /// `inc`/`dec`: a missing attribute is skipped; `@` and compound
    /// targets are unsupported.
    Skip,
    /// `diffMatchPatch`: every target must exist; a missing attribute, `@`
    /// or a compound target is a missing target.
    Refuse,
}

impl Unreached {
    /// For an attribute target the value lacks: `Ok` to skip it.
    fn missing_attribute(self, target: &Expr) -> Result<(), Fault> {
        match self {
            Self::Skip => Ok(()),
            Self::Refuse => Err(missing_target(target)),
        }
    }

    /// For `@` or a compound target.
    fn other(self, target: &Expr) -> Fault {
        match self {
            Self::Skip => Fault::unsupported(target),
            Self::Refuse => missing_target(target),
        }
    }
}

fn missing_target(target: &Expr) -> Fault {
    ApplyFault::MissingTarget {
        target: to_path(target),
    }
    .into()
}

/// Rewrites each leaf `targets` reach in `value` with `rewrite`, which
/// returns `None` to leave a leaf (and its container: nothing is copied) as
/// it is. A primitive `value` is returned as is. A slot several targets
/// reach is rewritten once under [`crate::Semantics::ContentLake`]
/// ([`Visited`]). O(targets + indices), plus the copies `prepare_edits`
/// charges.
pub(super) fn rewrite_leaves(
    targets: &[Expr],
    value: Value,
    unreached: Unreached,
    ctx: &mut Context,
    mut rewrite: impl FnMut(&Value, &Context) -> Result<Option<Value>, Fault>,
) -> Result<Value, Fault> {
    if container(&value) == Container::Primitive {
        return Ok(value);
    }
    let original_len = array_len(&value);
    let mut visited = Visited::new(original_len, ctx);
    let mut result = value;
    for target in targets {
        match op_target(target) {
            OpTarget::Indices => {
                let indices = to_indices(target, original_len, ctx, false)?;
                if let Value::Array(items) = &mut result {
                    prepare_edits(items, indices.len(), ctx)?;
                    for i in indices {
                        if let Some(slot) = visited.first_visit(i, items.len())
                            && let Some(current) = items.get(slot)
                            && let Some(new) = rewrite(current, ctx)?
                            && let Some(slot) = items.get_mut(slot)
                        {
                            *slot = new;
                        }
                    }
                }
            }
            OpTarget::Attribute(name) => {
                let Some(current) = result.as_object().and_then(|map| map.get(name)) else {
                    unreached.missing_attribute(target)?;
                    continue;
                };
                if let Some(new) = rewrite(current, ctx)?
                    && let Some(slot) = result.as_object_mut().and_then(|map| map.get_mut(name))
                {
                    *slot = new;
                }
            }
            OpTarget::SelfRef | OpTarget::Compound => return Err(unreached.other(target)),
        }
    }
    Ok(result)
}
