//! What a matched path step refers to: attribute names and array indices
//! (the `Expression` helpers of `@sanity/mutator`).

use crate::context::{Context, LIMITS};
use crate::error::{ApplyFault, Fault, LimitKind};
use crate::jsnum;
use crate::path::{Expr, Range};

/// What one target of an operation addresses: the cases the operations
/// tell apart.
#[derive(Debug, Clone, Copy)]
pub(crate) enum OpTarget<'a> {
    /// `@`: the value itself.
    SelfRef,
    /// An index or a range: array elements ([`to_indices`]).
    Indices,
    /// An attribute.
    Attribute(&'a str),
    /// A union, path, recursive descent or constraint: the matcher resolves
    /// these into the others, so an operation reaching one refuses it.
    Compound,
}

/// What `expr` addresses as an operation's target. Inlined: the operations
/// call it once per target from other modules.
#[inline]
pub(crate) fn op_target(expr: &Expr) -> OpTarget<'_> {
    match expr {
        Expr::SelfRef => OpTarget::SelfRef,
        Expr::Index(_) | Expr::Range(_) => OpTarget::Indices,
        Expr::Attribute(name) => OpTarget::Attribute(name),
        Expr::Union(_) | Expr::Path(_) | Expr::Recursive(_) | Expr::Constraint(_) => {
            OpTarget::Compound
        }
    }
}

pub(crate) fn is_index_reference(expr: &Expr) -> bool {
    matches!(expr, Expr::Index(_) | Expr::Range(_))
}

pub(crate) fn is_attribute_reference(expr: &Expr) -> bool {
    matches!(expr, Expr::Attribute(_))
}

/// The attribute name, or `""` for anything else (as in the original).
pub(crate) fn name(expr: &Expr) -> &str {
    match expr {
        Expr::Attribute(name) => name,
        Expr::SelfRef
        | Expr::Index(_)
        | Expr::Range(_)
        | Expr::Union(_)
        | Expr::Path(_)
        | Expr::Recursive(_)
        | Expr::Constraint(_) => "",
    }
}

fn length(len: Option<usize>) -> Result<f64, Fault> {
    len.map(jsnum::from_usize)
        .ok_or(Fault::Apply(ApplyFault::NotAnArray))
}

fn interpret_negative(index: f64, len: Option<usize>) -> Result<f64, Fault> {
    if index >= 0.0 {
        return Ok(index);
    }
    Ok(index + length(len)?)
}

fn truthy(n: Option<f64>) -> Option<f64> {
    n.filter(|v| *v != 0.0 && !v.is_nan())
}

/// Resolves a range against an array of `len` elements (`None` when the
/// value is not an array): `(start, end, step)`.
pub(crate) fn expand_range(range: &Range, len: Option<usize>) -> Result<(f64, f64, f64), Fault> {
    let start = interpret_negative(truthy(range.start).unwrap_or(0.0), len)?;
    let end = match truthy(range.end) {
        Some(end) => end,
        None => length(len)?,
    };
    let end = interpret_negative(end, len)?;
    let step = truthy(range.step).unwrap_or(1.0);
    Ok((start, end, step))
}

/// The indices an index or range refers to, in an array of `len` elements.
///
/// Under [`crate::Semantics::ContentLake`] a range is first clipped to the
/// array (one past its end when `grow`, where `set` and `insert` can still
/// write), so its size never depends on the bounds written in the path.
/// Every index is charged to the work budget before it is produced.
pub(crate) fn to_indices(
    expr: &Expr,
    len: Option<usize>,
    ctx: &mut Context,
    grow: bool,
) -> Result<Vec<f64>, Fault> {
    match expr {
        Expr::Index(index) => {
            ctx.charge(1)?;
            Ok(vec![interpret_negative(*index, len)?])
        }
        Expr::Range(range) => {
            let (mut start, mut end, step) = expand_range(range, len)?;
            if step < 0.0 {
                std::mem::swap(&mut start, &mut end);
            }
            if let Some(limit) = ctx.clip(len, grow) {
                end = end.min(jsnum::from_usize(limit));
                if start < 0.0 {
                    // Skip whole steps, keeping a fractional start's phase.
                    start += (-start).ceil();
                }
            }
            let count = (end - start).ceil();
            if count > jsnum::from_usize(LIMITS.max_range_indices) {
                return Err(LimitKind::RangeSize.into());
            }
            ctx.charge(jsnum::slot(count, LIMITS.max_range_indices + 1).unwrap_or(0))?;
            let mut indices = Vec::new();
            let mut i = start;
            // The length guard also stops ranges beyond 2^53, where `i + 1 == i`.
            while i < end && indices.len() <= LIMITS.max_range_indices {
                indices.push(i);
                i += 1.0;
            }
            Ok(indices)
        }
        Expr::Attribute(_)
        | Expr::SelfRef
        | Expr::Union(_)
        | Expr::Path(_)
        | Expr::Recursive(_)
        | Expr::Constraint(_) => Err(Fault::unsupported(expr)),
    }
}

/// How many field references a matched step stands for (one per index of a
/// range, one for an attribute). `@sanity/mutator` follows a lead that many
/// times.
pub(crate) fn field_reference_count(
    expr: &Expr,
    len: Option<usize>,
    ctx: &mut Context,
) -> Result<usize, Fault> {
    match op_target(expr) {
        OpTarget::Indices => Ok(to_indices(expr, len, ctx, false)?.len()),
        OpTarget::Attribute(_) => Ok(1),
        OpTarget::SelfRef | OpTarget::Compound => Err(Fault::unsupported(expr)),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::Semantics;
    use crate::path::Path;

    fn bracketed(path: &str) -> Expr {
        let parsed = Path::parse(path).unwrap_or_else(|e| panic!("{e}"));
        match parsed.expr() {
            Expr::Union(nodes) => nodes[0].clone(),
            other => panic!("{other:?} is not bracketed"),
        }
    }

    fn indices(path: &str, len: usize, semantics: Semantics, grow: bool) -> Vec<f64> {
        let mut ctx = Context::new(semantics);
        to_indices(&bracketed(path), Some(len), &mut ctx, grow).unwrap_or_else(|e| panic!("{e:?}"))
    }

    #[test]
    fn to_indices_cases() {
        let text = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/matcher_cases.json"
        ));
        let all: Value = serde_json::from_str(text).expect("the fixture is JSON");
        for case in all["toIndices"]
            .as_array()
            .cloned()
            .expect("the fixture holds an array")
        {
            let path = case["path"].as_str().expect("the fixture holds a string");
            let len = case["length"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok());
            let got = indices(path, len.unwrap_or(0), Semantics::MutatorJs, false);
            let got: Vec<Value> = got
                .iter()
                .map(|&n| Value::from(&jsnum::to_value(n)))
                .collect();
            assert_eq!(Value::Array(got), case["expected"]);
        }
    }

    #[test]
    fn huge_ranges_are_refused() {
        let mut ctx = Context::new(Semantics::MutatorJs);
        assert!(to_indices(&bracketed("[0:99999999999]"), Some(3), &mut ctx, false).is_err());
    }

    #[test]
    fn content_lake_clips_ranges_to_the_array() {
        assert_eq!(
            indices("[0:999999]", 3, Semantics::ContentLake, false),
            [0.0, 1.0, 2.0]
        );
        assert_eq!(
            indices("[1:6]", 3, Semantics::ContentLake, true),
            [1.0, 2.0, 3.0]
        );
        assert_eq!(indices("[1:6]", 3, Semantics::MutatorJs, true).len(), 5);
    }
}
