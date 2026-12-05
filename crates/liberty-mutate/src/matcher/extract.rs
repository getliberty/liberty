//! Reads the values a path matches (`extract` and `extractWithPath` in
//! `@sanity/mutator`, MIT, see `THIRD-PARTY-NOTICES`). Follows
//! [`crate::Semantics::MutatorJs`].

use std::borrow::Cow;

use liberty_value::Value;

use crate::context::Context;
use crate::error::{ApplyFault, Error, Fault};
use crate::jsnum;
use crate::matcher::engine::{LeadTarget, Matcher};
use crate::matcher::expression::to_indices;
use crate::matcher::probe::js_key_positions;
use crate::matcher::start::Start;
use crate::path::{Expr, Path};
use crate::semantics::Semantics;

/// One step of the location of an extracted value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathSegment {
    /// An object attribute.
    Key(String),
    /// An array index.
    Index(usize),
}

/// The values `path` matches in `value`, in match order.
pub fn extract(path: &Path, value: &Value) -> Result<Vec<Value>, Error> {
    Ok(extract_with_path(path, value)?
        .into_iter()
        .map(|(_, v)| v)
        .collect())
}

/// The values `path` matches in `value`, each with its location.
///
/// Unlike the original, a negative index that still points before the
/// start of an array (`[-5]` on two elements) yields nothing instead of an
/// `undefined` value.
pub fn extract_with_path(
    path: &Path,
    value: &Value,
) -> Result<Vec<(Vec<PathSegment>, Value)>, Error> {
    let mut found = Vec::new();
    let mut ctx = Context::new(Semantics::MutatorJs);
    let walked = Start::of(path)
        .and_then(|start| start.begin(&mut ctx).map(Cow::into_owned))
        .and_then(|matcher| walk(&matcher, value, &mut Vec::new(), &mut found, &mut ctx));
    walked.map_err(|fault| fault.into_extract_error(path.source()))?;
    Ok(found
        .into_iter()
        .map(|(location, v)| (location, v.clone()))
        .collect())
}

type Found<'v> = Vec<(Vec<PathSegment>, &'v Value)>;

fn walk<'v>(
    matcher: &Matcher,
    value: &'v Value,
    location: &mut Vec<PathSegment>,
    found: &mut Found<'v>,
    ctx: &mut Context,
) -> Result<(), Fault> {
    let result = matcher.match_value(value, ctx)?;
    for lead in &result.leads {
        let next = &result.matchers[lead.matcher];
        for _ in 0..lead.copies {
            let selected = match &lead.target {
                LeadTarget::Step(step) => children(step, value, ctx)?,
                LeadTarget::Children { count } => all_children(value, *count),
            };
            for (segment, child) in selected {
                let pushed = segment.is_some();
                location.extend(segment);
                walk(next, child, location, found, ctx)?;
                if pushed {
                    location.pop();
                }
            }
        }
    }
    for target in &result.targets {
        for (segment, child) in children(target, value, ctx)? {
            let mut at = location.clone();
            at.extend(segment);
            found.push((at, child));
        }
    }
    Ok(())
}

type Selected<'v> = Vec<(Option<PathSegment>, &'v Value)>;

/// The first `count` children of `value`, in JavaScript key order.
fn all_children(value: &Value, count: usize) -> Selected<'_> {
    match value {
        Value::Array(items) => items
            .iter()
            .take(count)
            .enumerate()
            .map(|(i, item)| (Some(PathSegment::Index(i)), item))
            .collect(),
        Value::Object(map) => js_key_positions(map, count)
            .into_iter()
            .filter_map(|p| map.get_index(p))
            .map(|(k, v)| (Some(PathSegment::Key(k.to_string())), v))
            .collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Vec::new(),
    }
}

/// The values a target selects in `value`, each with the step leading to
/// it (`None` for the value itself).
fn children<'v>(target: &Expr, value: &'v Value, ctx: &mut Context) -> Result<Selected<'v>, Fault> {
    match target {
        Expr::Index(_) | Expr::Range(_) => {
            let Value::Array(items) = value else {
                return Ok(Vec::new());
            };
            Ok(to_indices(target, Some(items.len()), ctx, false)?
                .into_iter()
                .filter_map(|i| {
                    let slot = jsnum::slot(i, items.len())?;
                    Some((Some(PathSegment::Index(slot)), items.get(slot)?))
                })
                .collect())
        }
        Expr::Attribute(name) => match value {
            Value::Object(map) => Ok(map
                .position(name)
                .and_then(|p| map.get_index(p))
                .map(|(k, v)| (Some(PathSegment::Key(k.to_string())), v))
                .into_iter()
                .collect()),
            Value::Array(_) => Ok(Vec::new()),
            // The original throws "getAttribute only applies to plain objects".
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                Err(ApplyFault::NotAContainer.into())
            }
        },
        Expr::SelfRef => Ok(vec![(None, value)]),
        Expr::Union(_) | Expr::Path(_) | Expr::Recursive(_) | Expr::Constraint(_) => {
            Err(Fault::unsupported(target))
        }
    }
}
