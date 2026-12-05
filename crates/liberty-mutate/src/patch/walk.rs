//! Walks a value depth-first along the matcher's leads and applies the
//! operation where the matcher delivers targets.
//!
//! Port of `process` in `@sanity/mutator`'s `Patcher` (MIT, see
//! `THIRD-PARTY-NOTICES`). The walk takes each child it enters out of its
//! slot and puts the result back; reaching the slot path-copies the
//! container if another version of the document shares it, so containers
//! the walk never enters stay shared.

use liberty_value::{MAX_DEPTH, Object, Value};

use crate::context::Context;
use crate::error::{Fault, LimitKind};
use crate::jsnum;
use crate::matcher::engine::{LeadTarget, MatchResult, Matcher};
use crate::matcher::expression::to_indices;
use crate::matcher::probe::{Container, container, js_key_positions};
use crate::ops::{Operation, prepare_edits};
use crate::patch::distinct::follow_distinct;
use crate::path::Expr;

/// An operation and how deep the values it places nest.
#[derive(Clone, Copy)]
pub(crate) struct Action<'a> {
    pub(crate) op: &'a Operation,
    /// [`crate::depth::of`] the deepest value the operation places.
    pub(crate) adds: usize,
}

/// A single attribute chain has no branches or filters. Walk its existing
/// nodes in O(steps) visits and O(1) scratch, copying only shared containers.
pub(super) fn attributes(
    steps: &[Expr],
    mut value: Value,
    action: Action<'_>,
    ctx: &mut Context,
) -> Result<Value, Fault> {
    let mut slot = &mut value;
    for (i, step) in steps.iter().enumerate() {
        let depth = i + 1;
        // As in process + match_value: one visit and one active descender.
        ctx.charge(2)?;
        if matches!(slot, Value::Array(_)) {
            break;
        }
        if depth == steps.len() {
            *slot = apply_targets(
                std::slice::from_ref(step),
                std::mem::take(slot),
                action,
                ctx,
                depth,
            )?;
            break;
        }
        let Expr::Attribute(name) = step else {
            return Err(Fault::unsupported(step));
        };
        let Some(child) = make_way(slot, name, action.op) else {
            break;
        };
        check_depth(child, depth + 1)?;
        slot = child;
    }
    Ok(value)
}

/// Applies `action` wherever `matcher` leads within `value`, which sits at
/// `depth` in the document (the document itself is 1).
pub(crate) fn process(
    matcher: &Matcher,
    value: Value,
    action: Action<'_>,
    ctx: &mut Context,
    depth: usize,
) -> Result<Value, Fault> {
    ctx.charge(1)?;
    let matched = matcher.match_value(&value, ctx)?;
    let result = if ctx.distinct() && matched.leads.len() > 1 {
        follow_distinct(&matched, value, action, ctx, depth)?
    } else {
        follow_all(&matched, value, action, ctx, depth)?
    };
    apply_targets(&matched.targets, result, action, ctx, depth)
}

fn apply_targets(
    targets: &[Expr],
    value: Value,
    action: Action<'_>,
    ctx: &mut Context,
    depth: usize,
) -> Result<Value, Fault> {
    if targets.is_empty() {
        return Ok(value);
    }
    if action.adds > 0 && depth + action.adds > MAX_DEPTH {
        return Err(LimitKind::DocumentDepth.into());
    }
    let result = action.op.apply(targets, value, ctx)?;
    // `set` turns a primitive it writes an attribute of into an object.
    check_depth(&result, depth)?;
    Ok(result)
}

fn check_depth(value: &Value, depth: usize) -> Result<(), Fault> {
    if depth > MAX_DEPTH && container(value) != Container::Primitive {
        return Err(LimitKind::DocumentDepth.into());
    }
    Ok(())
}

/// Follows every lead in order, each as many times as it was produced.
fn follow_all(
    matched: &MatchResult,
    mut result: Value,
    action: Action<'_>,
    ctx: &mut Context,
    depth: usize,
) -> Result<Value, Fault> {
    for lead in &matched.leads {
        let next = &matched.matchers[lead.matcher];
        for _ in 0..lead.copies {
            result = match &lead.target {
                LeadTarget::Step(step) => follow_step(step, next, result, action, ctx, depth)?,
                LeadTarget::Children { count } => {
                    follow_children(*count, next, result, action, ctx, depth)?
                }
            };
        }
    }
    Ok(result)
}

fn follow_step(
    step: &Expr,
    next: &Matcher,
    mut result: Value,
    action: Action<'_>,
    ctx: &mut Context,
    depth: usize,
) -> Result<Value, Fault> {
    match step {
        Expr::Index(_) | Expr::Range(_) => {
            let Value::Array(items) = &mut result else {
                // Only arrays have indices.
                return Ok(result);
            };
            let indices = to_indices(step, Some(items.len()), ctx, false)?;
            prepare_edits(items, indices.len(), ctx)?;
            for i in indices {
                if let Some(slot) = jsnum::slot(i, items.len()).and_then(|s| items.get_mut(s)) {
                    descend_into(slot, next, action, ctx, depth)?;
                }
            }
        }
        Expr::Attribute(name) => {
            if let Some(slot) = make_way(&mut result, name, action.op) {
                descend_into(slot, next, action, ctx, depth)?;
            }
        }
        Expr::SelfRef
        | Expr::Union(_)
        | Expr::Path(_)
        | Expr::Recursive(_)
        | Expr::Constraint(_) => {
            return Err(Fault::unsupported(step));
        }
    }
    Ok(result)
}

/// The attribute `name` of `result` to descend into. `set` and
/// `setIfMissing` create it (and replace a primitive `result` with an
/// object); other operations skip what is missing.
pub(crate) fn make_way<'v>(
    result: &'v mut Value,
    name: &str,
    op: &Operation,
) -> Option<&'v mut Value> {
    if container(result) == Container::Primitive {
        if !op.creates_path() {
            return None;
        }
        *result = Value::Object(Object::new());
    }
    let Value::Object(map) = result else {
        return None;
    };
    if map.get(name).is_none() {
        if !op.creates_path() {
            return None;
        }
        map.insert(name, Value::Object(Object::new()));
    }
    map.get_mut(name)
}

/// Descends into the first `count` children (those the value had when it
/// was matched), in JavaScript key order.
fn follow_children(
    count: usize,
    next: &Matcher,
    mut result: Value,
    action: Action<'_>,
    ctx: &mut Context,
    depth: usize,
) -> Result<Value, Fault> {
    match &mut result {
        Value::Array(items) => {
            let count = count.min(items.len());
            prepare_edits(items, count, ctx)?;
            for i in 0..count {
                if let Some(slot) = items.get_mut(i) {
                    descend_into(slot, next, action, ctx, depth)?;
                }
            }
        }
        Value::Object(map) => {
            for position in js_key_positions(map, count) {
                if let Some(slot) = map.get_index_mut(position) {
                    descend_into(slot, next, action, ctx, depth)?;
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
    Ok(result)
}

/// Processes the child in `slot` of a value at `depth`, moving it out and
/// back. Stepping into a container past [`MAX_DEPTH`] is refused here,
/// whether the walk just created it on its way or the input already nested
/// too deep: this is what bounds the recursion.
pub(crate) fn descend_into(
    slot: &mut Value,
    matcher: &Matcher,
    action: Action<'_>,
    ctx: &mut Context,
    depth: usize,
) -> Result<(), Fault> {
    check_depth(slot, depth + 1)?;
    let child = std::mem::take(slot);
    *slot = process(matcher, child, action, ctx, depth + 1)?;
    Ok(())
}
