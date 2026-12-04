//! `diff::`/`delta::` selector arguments: a port of groq-js `parser.ts`
//! `SELECTOR_BUILDER` (lines 726-911). Attribute names, `[]`, filters,
//! `.(…)` nesting, groups, tuples and `anywhere(e)` are selectors; anything
//! else is `InvalidDiffSelector`.

use super::{Lowerer, call, fold};
use crate::functions::UnsupportedFunc;
use crate::ir::{Func, Node, NodeKind, Selector};
use crate::syntax::ast::{BinaryOp, Expr, ExprKind, FuncCall, UnaryOp};
use crate::value::{Key, Value};
use crate::{Error, ValidationKind};

/// Lowers `expr` to a `NodeKind::Selector` node.
pub(crate) fn lower(lw: &mut Lowerer<'_>, expr: &Expr) -> Result<Node, Error> {
    Ok(Node::new(
        NodeKind::Selector(selector(lw, expr)?),
        expr.span,
    ))
}

fn selector(lw: &mut Lowerer<'_>, expr: &Expr) -> Result<Selector, Error> {
    match &expr.kind {
        // groq-js `group` returns the inner selector itself.
        ExprKind::Group(inner) => selector(lw, inner),
        ExprKind::Tuple(members) => Ok(Selector::Tuple(
            members
                .iter()
                .map(|member| selector(lw, member))
                .collect::<Result<_, _>>()?,
        )),
        ExprKind::ThisAttr(name) => Ok(Selector::Attribute {
            base: None,
            key: Key::from(&**name),
        }),
        ExprKind::Attr { base, name } => Ok(Selector::Attribute {
            base: Some(Box::new(selector(lw, base)?)),
            key: Key::from(&*name.name),
        }),
        ExprKind::ArrayTraversal(base) => Ok(Selector::ArrayCoerce(Box::new(selector(lw, base)?))),
        ExprKind::Bracket { base, index } => {
            let base = selector(lw, base)?;
            bracket(lw, base, index, expr)
        }
        ExprKind::Nested {
            base,
            selector: nested,
        } => nested_selector(lw, base, nested),
        ExprKind::Call(func_call) => anywhere(lw, func_call, expr),
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Number(_)
        | ExprKind::Str(_)
        | ExprKind::Array(_)
        | ExprKind::Object(_)
        | ExprKind::Everything
        | ExprKind::This
        | ExprKind::Parent(_)
        | ExprKind::Param(_)
        | ExprKind::PipeCall { .. }
        | ExprKind::Unary { .. }
        | ExprKind::Binary { .. }
        | ExprKind::InRange { .. }
        | ExprKind::Order { .. }
        | ExprKind::Pair { .. }
        | ExprKind::Slice { .. }
        | ExprKind::Projection { .. }
        | ExprKind::Deref { .. } => Err(invalid(expr)),
    }
}

/// `base.(nested)` in a selector.
fn nested_selector(lw: &mut Lowerer<'_>, base: &Expr, nested: &Expr) -> Result<Selector, Error> {
    let base = selector(lw, base)?;
    match selector(lw, nested)? {
        // groq-js `isSelectorNested` excludes `SelectorFuncCall`:
        // "Unexpected result parsing nested selector".
        Selector::Anywhere(_) => Err(invalid(nested)),
        inner => Ok(Selector::Nested {
            base: Box::new(base),
            nested: Box::new(inner),
        }),
    }
}

/// `anywhere(e)` (groq-js `SelectorFuncCall`, `parser.ts:859-870`), the
/// call `expr`; any other call is not a selector.
fn anywhere(lw: &mut Lowerer<'_>, func_call: &FuncCall, expr: &Expr) -> Result<Selector, Error> {
    // groq-js lowers the call as an expression first, so its own
    // errors (unknown function, arity) win.
    let node = call::call(lw, func_call)?;
    if let NodeKind::Call {
        func: Func::Unsupported(UnsupportedFunc::Anywhere),
        args,
        ..
    } = node.kind
        && let Ok([predicate]) = <[Node; 1]>::try_from(args.into_vec())
    {
        return Ok(Selector::Anywhere(Box::new(predicate)));
    }
    Err(invalid(expr))
}

/// `base[index]` in a selector (groq-js `parser.ts:756-768`): the index is
/// lowered as an expression, then classified by the restricted constant
/// evaluator: a number is invalid (element access), a string is an
/// attribute, anything else a filter.
fn bracket(
    lw: &mut Lowerer<'_>,
    base: Selector,
    index: &Expr,
    expr: &Expr,
) -> Result<Selector, Error> {
    let mut predicate = lw.expr(index)?;
    if restricted_constant(index) {
        // Only literals and arithmetic: folding them is the restricted
        // evaluation.
        fold::fold_literal(&mut predicate);
        if let NodeKind::Const(Value::Number(_)) = predicate.kind {
            return Err(invalid(expr));
        }
        if let NodeKind::Const(Value::String(name)) = &predicate.kind {
            return Ok(Selector::Attribute {
                base: Some(Box::new(base)),
                key: Key::from(&**name),
            });
        }
    }
    Ok(Selector::Filter {
        base: Box::new(base),
        predicate: Box::new(predicate),
    })
}

/// groq-js `canConstantEvaluate` (`constantEvaluate.ts:13-37`) without
/// parameters: `unverified:` groq-js knows parameter values while parsing,
/// so `a[$p]` with a string `$p` is an attribute there and a filter here.
fn restricted_constant(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Null | ExprKind::Bool(_) | ExprKind::Number(_) | ExprKind::Str(_) => true,
        ExprKind::Group(inner) => restricted_constant(inner),
        ExprKind::Unary {
            op: UnaryOp::Pos | UnaryOp::Neg,
            operand,
        } => restricted_constant(operand),
        ExprKind::Binary {
            op:
                BinaryOp::Add
                | BinaryOp::Sub
                | BinaryOp::Mul
                | BinaryOp::Div
                | BinaryOp::Mod
                | BinaryOp::Pow,
            lhs,
            rhs,
        } => restricted_constant(lhs) && restricted_constant(rhs),
        _ => false,
    }
}

fn invalid(expr: &Expr) -> Error {
    Error::validation(ValidationKind::InvalidDiffSelector, expr.span)
}
