//! A bound filter predicate as pushdown [`Constraint`]s (Contract C1): the
//! conjunction its top-level `&&` parts imply, each part translated only
//! when a constraint means exactly that expression, and [`Residual::Some`]
//! for every part that is not. One pass over the predicate, `O(nodes)`; no
//! evaluation, so nothing here can fail or change a result (the evaluator
//! re-applies the whole filter).
//!
//! Exactly translated (GROQ 1.x operators only; legacy ones have other null
//! rules): `path op constant` and `constant op path` for `==`, `!=`, `<`,
//! `<=`, `>`, `>=`; `path in [constants]` (`_type`/`_id` as their own
//! leaves); `_id in path(…)`; `defined(path)`; `references(constants)`;
//! `!`, `&&`, `||` of exact
//! parts; boolean constants; and a `match` whose compiled pattern matches
//! everything (`text::query("*")`), which is `true`. An `||` with a part
//! that is exactly `true` is `true` whatever its other part is.

use std::borrow::Cow;
use std::sync::Arc;

use crate::eval::{BoundParams, SanityScope};
use crate::functions::{GlobalFunc, SanityFunc, reference_ids};
use crate::ir::{Func, Node, NodeKind};
use crate::semantics::{BinaryOp, MatchPattern, Operator};
use crate::source::{
    AttrPath, CompareOp, Constraint, ID_ATTRIBUTE, Residual, Scalar, TYPE_ATTRIBUTE,
};
use crate::value::Value;

/// The constraints `predicate` implies and whether they are all of it.
/// Parts that are always `true` add no constraint.
pub(super) fn implied(
    predicate: &Node,
    params: &BoundParams,
    sanity: Option<&SanityScope>,
) -> (Vec<Constraint>, Residual) {
    let mut constraints = Vec::new();
    let mut residual = Residual::None;
    for part in predicate.conjuncts() {
        match exact(part, params, sanity) {
            Some(constraint) if is_true(&constraint) => {}
            Some(constraint) => constraints.push(constraint),
            None => residual = Residual::Some,
        }
    }
    (constraints, residual)
}

/// The constraint that means exactly `node`, if there is one.
fn exact(node: &Node, params: &BoundParams, sanity: Option<&SanityScope>) -> Option<Constraint> {
    match &node.kind {
        NodeKind::Const(_) | NodeKind::Param(_) => match params.node_const(node)? {
            Value::Bool(true) => Some(always()),
            Value::Bool(false) => Some(Constraint::Or(Vec::new())),
            _ => None,
        },
        NodeKind::Not(inner) => Some(Constraint::Not(Box::new(exact(inner, params, sanity)?))),
        NodeKind::And(left, right) => Some(Constraint::And(vec![
            exact(left, params, sanity)?,
            exact(right, params, sanity)?,
        ])),
        NodeKind::Or(left, right) => {
            let (left, right) = (exact(left, params, sanity), exact(right, params, sanity));
            if left.as_ref().is_some_and(is_true) || right.as_ref().is_some_and(is_true) {
                return Some(always());
            }
            Some(Constraint::Or(vec![left?, right?]))
        }
        NodeKind::Binary(Operator::Modern(op), left, right) => {
            binary(*op, left, right, params, sanity)
        }
        NodeKind::Call {
            func: Func::Global(GlobalFunc::Defined),
            args,
            ..
        } => match &**args {
            [operand] => Some(Constraint::Defined(operand.attribute_path()?)),
            _ => None,
        },
        NodeKind::Call {
            func: Func::Global(GlobalFunc::References),
            args,
            ..
        } => references(args, params, sanity),
        NodeKind::Match {
            pattern,
            compiled,
            rules,
            ..
        } if compiled
            .as_ref()
            .or_else(|| params.node_match(pattern, *rules))
            .is_some_and(MatchPattern::matches_everything) =>
        {
            Some(always())
        }
        _ => None,
    }
}

/// `references(args)` when every argument is constant; no string among them
/// names no document.
fn references(
    args: &[Node],
    params: &BoundParams,
    sanity: Option<&SanityScope>,
) -> Option<Constraint> {
    let ids: Option<Vec<_>> = args
        .iter()
        .map(|arg| node_const(arg, params, sanity))
        .collect();
    let ids = reference_ids(ids?.iter().map(|ids| &**ids));
    Some(if ids.is_empty() {
        Constraint::Or(Vec::new())
    } else {
        Constraint::References(ids)
    })
}

/// A constant value for `node`: an inline constant, a bound parameter, or a
/// zero-argument `sanity::projectId()` / `sanity::dataset()` call bound to
/// `sanity`.
fn node_const<'a>(
    node: &'a Node,
    params: &'a BoundParams,
    sanity: Option<&'a SanityScope>,
) -> Option<Cow<'a, Value>> {
    if let Some(value) = params.node_const(node) {
        return Some(Cow::Borrowed(value));
    }
    let NodeKind::Call { func, args, .. } = &node.kind else {
        return None;
    };
    if !args.is_empty() {
        return None;
    }
    match func {
        Func::Sanity(SanityFunc::ProjectId) => {
            Some(Cow::Owned(sanity.map_or(Value::Null, |s| {
                Value::String(s.project_id.clone())
            })))
        }
        Func::Sanity(SanityFunc::Dataset) => Some(Cow::Owned(
            sanity.map_or(Value::Null, |s| Value::String(s.dataset.clone())),
        )),
        _ => None,
    }
}

/// `left op right` with a GROQ 1.x operator.
fn binary(
    op: BinaryOp,
    left: &Node,
    right: &Node,
    params: &BoundParams,
    sanity: Option<&SanityScope>,
) -> Option<Constraint> {
    if let (Some(l), Some(r)) = (
        node_const(left, params, sanity),
        node_const(right, params, sanity),
    ) {
        return match crate::semantics::binary(op, &l, &r) {
            Value::Bool(true) => Some(always()),
            Value::Bool(false) => Some(Constraint::Or(Vec::new())),
            _ => None,
        };
    }
    if op == BinaryOp::In {
        let value = node_const(right, params, sanity)?;
        return membership(&left.attribute_path()?, &value);
    }
    let op = compare_op(op)?;
    if let (Some(path), Some(value)) = (left.attribute_path(), node_const(right, params, sanity)) {
        return Some(Constraint::Compare {
            path,
            op,
            value: scalar(&value)?,
        });
    }
    let value = node_const(left, params, sanity)?;
    Some(Constraint::Compare {
        path: right.attribute_path()?,
        op: mirrored(op),
        value: scalar(&value)?,
    })
}

/// `path in value`: a path pattern for `_id`, or an array of constants.
fn membership(path: &AttrPath, value: &Value) -> Option<Constraint> {
    let id = path.is_single(ID_ATTRIBUTE);
    let ty = path.is_single(TYPE_ATTRIBUTE);
    match value {
        Value::Path(pattern) if id => Some(Constraint::IdMatches(Arc::clone(pattern))),
        Value::Array(items) => {
            let strings: Option<Vec<Arc<str>>> = items
                .iter()
                .map(|item| match item {
                    Value::String(text) => Some(Arc::clone(text)),
                    _ => None,
                })
                .collect();
            match strings {
                Some(names) if ty => Some(Constraint::TypeIn(names)),
                Some(ids) if id => Some(Constraint::IdIn(ids)),
                _ => {
                    // `x in [a, b]` is `x == a || x == b`: equality is never
                    // null, so the disjunction is exactly membership.
                    let equal = items
                        .iter()
                        .map(|item| {
                            Some(Constraint::Compare {
                                path: path.clone(),
                                op: CompareOp::Eq,
                                value: scalar(item)?,
                            })
                        })
                        .collect::<Option<Vec<_>>>()?;
                    Some(Constraint::Or(equal))
                }
            }
        }
        _ => None,
    }
}

/// A constant a constraint can carry.
fn scalar(value: &Value) -> Option<Scalar> {
    match value {
        Value::Null => Some(Scalar::Null),
        Value::Bool(b) => Some(Scalar::Bool(*b)),
        Value::Number(n) => Some(Scalar::Number(*n)),
        Value::String(text) => Some(Scalar::String(Arc::clone(text))),
        _ => None,
    }
}

fn compare_op(op: BinaryOp) -> Option<CompareOp> {
    Some(match op {
        BinaryOp::Equal => CompareOp::Eq,
        BinaryOp::NotEqual => CompareOp::NotEq,
        BinaryOp::Less => CompareOp::Lt,
        BinaryOp::LessOrEqual => CompareOp::LtEq,
        BinaryOp::Greater => CompareOp::Gt,
        BinaryOp::GreaterOrEqual => CompareOp::GtEq,
        _ => return None,
    })
}

/// The operator with its operands swapped: `c < x` is `x > c`.
fn mirrored(op: CompareOp) -> CompareOp {
    match op {
        CompareOp::Eq | CompareOp::NotEq => op,
        CompareOp::Lt => CompareOp::Gt,
        CompareOp::LtEq => CompareOp::GtEq,
        CompareOp::Gt => CompareOp::Lt,
        CompareOp::GtEq => CompareOp::LtEq,
    }
}

/// The constraint every document meets.
fn always() -> Constraint {
    Constraint::And(Vec::new())
}

fn is_true(constraint: &Constraint) -> bool {
    matches!(constraint, Constraint::And(parts) if parts.is_empty())
}
