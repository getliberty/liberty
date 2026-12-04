//! Traversal chains (`a.b`, `a[…]`, `a[]`, `a{…}`, `a->`) composed with the
//! groq-js traversal algebra: a line-by-line port of groq-js 03efc92
//! `src/traversal.ts` (`traverseArray`, `traversePlain`, `traverseElement`,
//! `traverseProjection`, `join`, `map`, `flatMap`) driven like `parser.ts`
//! `traverse` (lines 95-111): the steps are folded right to left, then a
//! chain on `*`, an array literal or a pipe call is wrapped in
//! `traverseArray(identity, …)`.
//!
//! A chain with a parameter bracket (`a[$p]`, `a[$from..$to]`) cannot be
//! composed before `bind`: the bracket's class decides how every other step
//! composes. Such a chain is lowered *deferred* (see [`Deferred`]) and
//! recomposed at `bind` (`super::bracket`).
//!
//! Complexity: O(steps) per chain, at lowering or bind time only.

use super::algebra::compose;
use super::legacy;
use crate::ir::{Node, NonObject, ObjectItem};
use crate::lower::LexicalScope;
use crate::lower::bracket::{self, Bracket, SliceBounds};
use crate::lower::deferred;
use crate::lower::{Lowerer, call};
use crate::semantics::RangeEnd;
use crate::syntax::Span;
use crate::syntax::ast::{Expr, ExprKind, FuncCall};
use crate::value::Key;
use crate::{Error, GroqVersion, Invariant};

/// One postfix step of a chain, classified.
#[derive(Debug)]
pub(crate) struct Step {
    pub(crate) kind: StepKind,
    /// The source of the chain up to and including this step.
    pub(crate) span: Span,
}

#[derive(Debug)]
pub(crate) enum StepKind {
    /// `.name`, `["name"]`: groq-js `traversePlain`.
    Attribute(Key),
    /// `->` (`->name` is `Deref` then `Attribute`, which composes the same as
    /// groq-js's single wrapped step: plain steps are associative).
    Deref,
    /// `[n]`: groq-js `traverseElement`.
    Element(i64),
    /// `[a..b]`: groq-js `traverseArray`. `end` is exclusive (see
    /// [`slice_end`]).
    Slice { start: i64, end: i64 },
    /// `[predicate]`: groq-js `traverseArray`.
    Filter(Node),
    /// `[]`: groq-js `traverseArray`.
    ArrayCoerce,
    /// `{…}`: groq-js `traverseProjection`.
    Projection(Box<[ObjectItem]>, NonObject),
    /// A bracket whose restricted constant contains a parameter.
    ParamBracket(Node),
    /// A slice with a parameter in a bound.
    ParamSlice { lo: Node, hi: Node, end: RangeEnd },
}

/// Lowers the postfix chain ending at `expr`.
pub(crate) fn lower(lw: &mut Lowerer<'_>, expr: &Expr) -> Result<Node, Error> {
    let legacy_root = lw.version == GroqVersion::Legacy && lw.scopes.is_empty();
    let mut postfix = Vec::new();
    let mut current = expr;
    let base = loop {
        match &current.kind {
            // Legacy GROQ composes through parentheses (`legacy` module).
            ExprKind::Group(inner) if legacy_root => current = inner,
            ExprKind::Attr { base, .. }
            | ExprKind::ArrayTraversal(base)
            | ExprKind::Bracket { base, .. }
            | ExprKind::Slice { base, .. }
            | ExprKind::Projection { base, .. }
            | ExprKind::Deref { base, .. } => {
                postfix.push(current);
                current = base;
            }
            _ => break current,
        }
    };
    // groq-js `parser.ts:106`: `*`, array literals and pipe calls are arrays.
    let array_base = matches!(
        base.kind,
        ExprKind::Everything | ExprKind::Array(_) | ExprKind::PipeCall { .. }
    );
    let mut steps = Vec::with_capacity(postfix.len() + 1);
    let base_node = match legacy_pipe_subscript(base) {
        Some((stream, call, subscript)) if legacy_root => {
            let piped = call::pipe(lw, stream, call)?;
            lower_step(lw, subscript, &mut steps)?;
            piped
        }
        _ => lw.expr(base)?,
    };
    for step in postfix.into_iter().rev() {
        lower_step(lw, step, &mut steps)?;
    }
    let deferred = steps.iter().any(|step| {
        matches!(
            step.kind,
            StepKind::ParamBracket(_) | StepKind::ParamSlice { .. }
        )
    });
    if deferred {
        return Ok(deferred::defer(base_node, array_base, steps, expr.span));
    }
    if legacy_root {
        return Ok(legacy::compose(base_node, array_base, steps));
    }
    Ok(compose(base_node, array_base, steps, expr.span))
}

/// `stream[n] | f(…)` as legacy GROQ reads it: `f` applies to `stream`,
/// then `[n]` picks from the result. Returns the
/// stream, the call and the subscript.
fn legacy_pipe_subscript(expr: &Expr) -> Option<(&Expr, &FuncCall, &Expr)> {
    let ExprKind::PipeCall { base, call } = &expr.kind else {
        return None;
    };
    match &base.kind {
        ExprKind::Bracket {
            base: stream,
            index,
        } if matches!(index.kind, ExprKind::Number(_)) => Some((stream, call, base)),
        _ => None,
    }
}

/// Lowers one postfix expression into its step(s), in source order.
fn lower_step(lw: &mut Lowerer<'_>, expr: &Expr, steps: &mut Vec<Step>) -> Result<(), Error> {
    let span = expr.span;
    let mut push = |kind| steps.push(Step { kind, span });
    match &expr.kind {
        ExprKind::Attr { name, .. } => push(StepKind::Attribute(Key::from(&*name.name))),
        ExprKind::ArrayTraversal(_) => push(StepKind::ArrayCoerce),
        ExprKind::Bracket { index, .. } => {
            let index = lw.within(LexicalScope::Filter, |lw| lw.expr(index))?;
            push(match bracket::classify(index)? {
                Bracket::Element(index) => StepKind::Element(index),
                Bracket::Attribute(key) => StepKind::Attribute(key),
                Bracket::Filter(predicate) => StepKind::Filter(predicate),
                Bracket::Deferred(index) => StepKind::ParamBracket(index),
            });
        }
        ExprKind::Slice { range, .. } => {
            let lo = lw.expr(&range.lo)?;
            let hi = lw.expr(&range.hi)?;
            let end = if range.inclusive {
                RangeEnd::Inclusive
            } else {
                RangeEnd::Exclusive
            };
            push(match bracket::slice(lo, hi, end, span)? {
                SliceBounds::Constant { start, end } => StepKind::Slice { start, end },
                SliceBounds::Deferred { lo, hi } => StepKind::ParamSlice { lo, hi, end },
            });
        }
        ExprKind::Projection { entries, .. } => {
            let object = lw.within(LexicalScope::Projection, |lw| lw.object(entries))?;
            let non_object = match lw.version {
                GroqVersion::Modern => NonObject::Null,
                GroqVersion::Legacy => NonObject::ProjectUnlessNull,
            };
            push(StepKind::Projection(object, non_object));
        }
        ExprKind::Deref { attr, .. } => {
            push(StepKind::Deref);
            if let Some(attr) = attr {
                push(StepKind::Attribute(Key::from(&*attr.name)));
            }
        }
        _ => return Err(Error::internal(Invariant::NotATraversalStep, expr.span)),
    }
    Ok(())
}

/// The exclusive end of a slice from its written bound (groq-js `Slice`
/// executor, `evaluate.ts:412-449`): an inclusive bound `b` ends at `b + 1`,
/// except `-1`, which means "through the last element" and becomes
/// [`i64::MAX`] (a negative end stays relative to the length).
pub(crate) fn slice_end(bound: i64, end: RangeEnd) -> i64 {
    match end {
        RangeEnd::Exclusive => bound,
        RangeEnd::Inclusive if bound == -1 => i64::MAX,
        RangeEnd::Inclusive => bound.saturating_add(1),
    }
}

#[cfg(test)]
mod tests {
    use crate::ParseOptions;
    use crate::ir::{Node, NodeKind};
    use crate::lower::expr::lowerer::lower_default as lower;
    use crate::syntax;

    /// A compact rendering of the traversal shape of `node`.
    fn shape(node: &Node, params: &[crate::ir::ParamSlot]) -> String {
        match &node.kind {
            NodeKind::This => "@".to_owned(),
            NodeKind::Everything => "*".to_owned(),
            NodeKind::Param(slot) => format!("${}", params[*slot].name),
            NodeKind::AttributeAccess { base, key } => format!("{}.{key}", shape(base, params)),
            NodeKind::ElementAccess { base, index, .. } => {
                format!("{}[{index}]", shape(base, params))
            }
            NodeKind::Slice { base, start, end } => {
                format!("{}[{start}:{end}]", shape(base, params))
            }
            NodeKind::Filter { base, .. } => format!("filter({})", shape(base, params)),
            NodeKind::ArrayCoerce(base) => format!("{}[]", shape(base, params)),
            NodeKind::Deref { base } => format!("{}->", shape(base, params)),
            NodeKind::Projection { base, .. } => format!("proj({})", shape(base, params)),
            NodeKind::Map { base, body, .. } => {
                format!("map({}, {})", shape(base, params), shape(body, params))
            }
            NodeKind::FlatMap { base, body } => {
                format!("flatmap({}, {})", shape(base, params), shape(body, params))
            }
            NodeKind::ParamBracket { base, index } => {
                format!("defer({}, {})", shape(base, params), shape(index, params))
            }
            NodeKind::InRange { lo, hi, .. } => {
                format!("{}..{}", shape(lo, params), shape(hi, params))
            }
            other => format!("<{other:?}>"),
        }
    }

    fn lowered(query: &str) -> String {
        let program = syntax::testing::parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        let ir =
            lower(&program, &ParseOptions::default()).unwrap_or_else(|e| panic!("{query}: {e}"));
        shape(&ir.root, &ir.params)
    }

    #[test]
    fn composes_like_groq_js() {
        assert_eq!(lowered("a.b"), "@.a.b");
        assert_eq!(lowered("a[0].b"), "@.a[0].b");
        assert_eq!(lowered("a[].b"), "map(@.a[], @.b)");
        assert_eq!(lowered("a[].b[].c"), "flatmap(@.a[], map(@.b[], @.c))");
        assert_eq!(lowered("a[].b[0]"), "map(@.a[], @.b[0])");
        assert_eq!(lowered("*.a"), "map(*, @.a)");
        assert_eq!(lowered("(*).a"), "*.a");
        assert_eq!(lowered("*[0]"), "*[0]");
        assert_eq!(lowered("*[x][0].y"), "filter(*)[0].y");
        assert_eq!(lowered("*[x].y"), "map(filter(*), @.y)");
        assert_eq!(lowered("*{x}[0]"), "map(*, proj(@))[0]");
        assert_eq!(lowered("a{x}"), "proj(@.a)");
        assert_eq!(lowered("a[]{x}"), "map(@.a[], proj(@))");
        assert_eq!(lowered("a->b"), "@.a->.b");
        assert_eq!(lowered("a[]->b"), "map(@.a[], @->.b)");
    }

    #[test]
    fn slices_store_an_exclusive_end() {
        assert_eq!(lowered("a[1..2]"), "@.a[1:3]");
        assert_eq!(lowered("a[1...2]"), "@.a[1:2]");
        assert_eq!(lowered("a[1...-1]"), "@.a[1:-1]");
        assert_eq!(lowered("a[1..-2]"), "@.a[1:-1]");
        assert_eq!(lowered("a[0..-1]"), format!("@.a[0:{}]", i64::MAX));
    }

    #[test]
    fn defers_chains_with_parameter_brackets() {
        assert_eq!(lowered("a[$p].b"), "defer(@.a, defer(@, $p).b)");
        assert_eq!(lowered("*[$p]"), "defer(*, defer(@[], $p))");
        assert_eq!(
            lowered("a[$p..1]{x}"),
            "defer(@.a, proj(defer(@, $p..<Const(Number(1.0))>)))"
        );
        // A parameter outside the restricted constant form is a filter.
        assert_eq!(lowered("a[x == $p]"), "filter(@.a)");
    }
}
