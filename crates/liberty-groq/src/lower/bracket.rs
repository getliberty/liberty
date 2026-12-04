//! Bracket classification (`[n]` element, `["k"]` attribute, `[pred]`
//! filter, slices) with groq-js's *restricted* constant evaluator
//! (03efc92 `src/shared/constantEvaluate.ts`), as `parser.ts`
//! `square_bracket` (lines 622-649) and `slice` (lines 651-685) use it.
//!
//! Restricted means: only literals, parameters, unary `+`/`-` and binary
//! `+ - * / % **` (`canConstantEvaluate`). Anything else keeps a bracket a
//! filter even when the general fold could compute it (`[count([1])]`
//! filters on `1`). The value is computed by the real evaluator (one source
//! of semantics); the restriction only decides *whether* to compute it.
//! groq-js inlines parameters first (`parser.ts` `param`), so a bracket
//! whose restricted constant has a parameter is classified at `bind`
//! (`lower::deferred`).

use super::traversal::slice_end;
use crate::eval::{EvalContext, Evaluator, Scope};
use crate::ir::{Node, NodeKind, node_kinds};
use crate::semantics::{BinaryOp, RangeEnd, UnaryOp};
use crate::source::MemorySource;
use crate::syntax::Span;
use crate::value::{DateTime, Key, Value};
use crate::{Error, ValidationKind};

/// What a `[…]` bracket is.
#[derive(Debug)]
pub(super) enum Bracket {
    Element(i64),
    Attribute(Key),
    Filter(Node),
    /// The restricted constant contains a parameter: classified at `bind`.
    Deferred(Node),
}

/// The bounds of a `[lo..hi]` slice.
#[derive(Debug)]
pub(super) enum SliceBounds {
    /// Constant: `end` is exclusive ([`slice_end`]).
    Constant { start: i64, end: i64 },
    /// A bound reads a parameter: classified at `bind`.
    Deferred { lo: Node, hi: Node },
}

/// Whether `node` is a restricted constant (groq-js `canConstantEvaluate`),
/// and whether it reads a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Restricted {
    No,
    Constant,
    WithParameter,
}

/// Classifies the lowered bracket content `index` (groq-js
/// `square_bracket`): an integer number is element access (a non-integer
/// one is `NonIntegerIndex`), a string attribute access, anything else a
/// filter on the original expression.
pub(super) fn classify(index: Node) -> Result<Bracket, Error> {
    match restricted(&index) {
        Restricted::No => Ok(Bracket::Filter(index)),
        Restricted::WithParameter => Ok(Bracket::Deferred(index)),
        Restricted::Constant => match constant(&index)? {
            Value::Number(n) => Ok(Bracket::Element(integer(n).ok_or_else(|| {
                Error::validation(ValidationKind::NonIntegerIndex, index.span)
            })?)),
            Value::String(key) => Ok(Bracket::Attribute(Key::from(key))),
            Value::Null
            | Value::Bool(_)
            | Value::Array(_)
            | Value::Object(_)
            | Value::DateTime(_)
            | Value::Path(_) => Ok(Bracket::Filter(index)),
        },
    }
}

/// Whether `index` is a restricted constant (with or without a parameter),
/// so its bracket is element or attribute access rather than a filter.
pub(super) fn is_restricted(index: &Node) -> bool {
    restricted(index) != Restricted::No
}

/// Whether a bracket with this index is only classified at `bind`.
pub(super) fn depends_on_parameter(index: &Node) -> bool {
    restricted(index) == Restricted::WithParameter
}

/// Classifies slice bounds (groq-js `slice`): both must be restricted
/// constant numbers (`NonConstantSlice`), then integers (`NonIntegerSlice`).
pub(super) fn slice(lo: Node, hi: Node, end: RangeEnd, span: Span) -> Result<SliceBounds, Error> {
    let kinds = (restricted(&lo), restricted(&hi));
    if kinds.0 == Restricted::No || kinds.1 == Restricted::No {
        return Err(Error::validation(ValidationKind::NonConstantSlice, span));
    }
    if kinds.0 == Restricted::WithParameter || kinds.1 == Restricted::WithParameter {
        return Ok(SliceBounds::Deferred { lo, hi });
    }
    let (Value::Number(start), Value::Number(stop)) = (constant(&lo)?, constant(&hi)?) else {
        return Err(Error::validation(ValidationKind::NonConstantSlice, span));
    };
    match (integer(start), integer(stop)) {
        (Some(start), Some(stop)) => Ok(SliceBounds::Constant {
            start,
            end: slice_end(stop, end),
        }),
        _ => Err(Error::validation(ValidationKind::NonIntegerSlice, span)),
    }
}

/// groq-js `canConstantEvaluate`, on lowered nodes (groups are gone).
fn restricted(node: &Node) -> Restricted {
    match &node.kind {
        NodeKind::Const(_) => Restricted::Constant,
        NodeKind::Param(_) => Restricted::WithParameter,
        NodeKind::Unary(UnaryOp::Plus | UnaryOp::Negate, operand) => restricted(operand),
        NodeKind::Binary(op, left, right)
            if matches!(
                op.binary_op(),
                Some(
                    BinaryOp::Add
                        | BinaryOp::Subtract
                        | BinaryOp::Multiply
                        | BinaryOp::Divide
                        | BinaryOp::Remainder
                        | BinaryOp::Power
                )
            ) =>
        {
            match (restricted(left), restricted(right)) {
                (Restricted::No, _) | (_, Restricted::No) => Restricted::No,
                (Restricted::WithParameter, _) | (_, Restricted::WithParameter) => {
                    Restricted::WithParameter
                }
                (Restricted::Constant, Restricted::Constant) => Restricted::Constant,
            }
        }
        // `!x` and the other binary operators, besides what the arms above take.
        node_kinds!(
            operators,
            NodeKind::This,
            NodeKind::Parent(_),
            NodeKind::Everything,
            NodeKind::Context(_),
            NodeKind::Call { .. },
            NodeKind::Pipe { .. },
            steps,
            NodeKind::Deref { .. },
            NodeKind::ParamBracket { .. },
            NodeKind::Selector(_),
            NodeKind::Tuple(_),
            NodeKind::Shared { .. },
            NodeKind::Invariant { .. },
            NodeKind::Indexed { .. },
        ) => Restricted::No,
    }
}

/// The value of a parameter-free restricted constant, computed by the
/// evaluator over an empty source (as `fold` does). Non-finite results are
/// already null (`Value::number`), like groq-js `fromNumber`.
fn constant(node: &Node) -> Result<Value, Error> {
    let source = MemorySource::default();
    let cx = EvalContext::new(DateTime::EPOCH);
    Evaluator::new(&source, &cx).eval(node, &Scope::root(&Value::Null))
}

/// `n` as an index when it is an integer (`Number.isInteger`); huge
/// integers saturate, which keeps them out of range.
#[expect(
    clippy::cast_possible_truncation,
    reason = "an integral f64 converts exactly or saturates, both intended"
)]
fn integer(n: f64) -> Option<i64> {
    (n.fract() == 0.0).then_some(n as i64)
}

#[cfg(test)]
mod tests {
    use super::{Bracket, classify};
    use crate::ir::Node;
    use crate::lower::Lowerer;
    use crate::syntax;

    fn bracket(index: &str) -> Bracket {
        let program = syntax::testing::parse(index).unwrap_or_else(|e| panic!("{index}: {e}"));
        let mut lowerer = Lowerer::new(&crate::ParseOptions::default(), &[]);
        let node: Node = lowerer
            .expr(&program.body)
            .unwrap_or_else(|e| panic!("{index}: {e}"));
        classify(node).unwrap_or_else(|e| panic!("{index}: {e}"))
    }

    #[test]
    fn restricted_constants_classify() {
        assert!(matches!(bracket("1"), Bracket::Element(1)));
        assert!(matches!(bracket("-1"), Bracket::Element(-1)));
        assert!(matches!(bracket("2 ** 3 - 1"), Bracket::Element(7)));
        assert!(matches!(bracket("1e300 * 1e300"), Bracket::Filter(_)));
        assert!(matches!(bracket("'a' + 'b'"), Bracket::Attribute(k) if k.as_str() == "ab"));
        assert!(matches!(bracket("$p"), Bracket::Deferred(_)));
        assert!(matches!(bracket("$p + 1"), Bracket::Deferred(_)));
    }

    #[test]
    fn everything_else_filters() {
        for index in ["true", "null", "[1][0]", "a", "1 == 1", "!true", "$p == 1"] {
            assert!(
                matches!(bracket(index), Bracket::Filter(_)),
                "{index} is not a filter"
            );
        }
    }
}
