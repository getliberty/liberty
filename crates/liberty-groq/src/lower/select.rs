//! `select(cond => value, …, fallback)`: argument order rules
//! (`SelectFallbackNotLast`, `SelectMultipleFallbacks`), groq-js
//! `parser.ts:355-380` (the `func_call` select branch).

use super::Lowerer;
use crate::ir::{Node, NodeKind};
use crate::syntax::ast::{ExprKind, FuncCall};
use crate::{Error, GroqVersion, ValidationKind};

/// Lowers a `select()` call to a `Select` node: `cond => value` pairs in
/// order, then at most one fallback, which must come last. Arguments are
/// lowered in order, so the first invalid argument is the one reported.
///
/// Legacy GROQ has no
/// order rules: a plain argument anywhere is the result when it is reached,
/// so it ends the alternatives and every later argument is unreachable.
pub(crate) fn lower(lw: &mut Lowerer<'_>, call: &FuncCall) -> Result<Node, Error> {
    if lw.version == GroqVersion::Legacy {
        return legacy(lw, call);
    }
    let mut alternatives = Vec::new();
    let mut fallback: Option<Node> = None;
    for arg in &call.args {
        if let ExprKind::Pair { cond, value } = &arg.kind {
            if fallback.is_some() {
                return Err(Error::validation(
                    ValidationKind::SelectFallbackNotLast,
                    arg.span,
                ));
            }
            alternatives.push((lw.expr(cond)?, lw.expr(value)?));
        } else {
            if fallback.is_some() {
                return Err(Error::validation(
                    ValidationKind::SelectMultipleFallbacks,
                    arg.span,
                ));
            }
            fallback = Some(lw.expr(arg)?);
        }
    }
    Ok(Node::new(
        NodeKind::Select {
            alternatives: alternatives.into(),
            fallback: fallback.map(Box::new),
        },
        call.span,
    ))
}

/// Legacy `select()`: the first plain argument is the fallback; arguments
/// after it are lowered (for their errors) and dropped.
fn legacy(lw: &mut Lowerer<'_>, call: &FuncCall) -> Result<Node, Error> {
    let mut alternatives = Vec::new();
    let mut fallback: Option<Node> = None;
    for arg in &call.args {
        let pair = match &arg.kind {
            ExprKind::Pair { cond, value } => Some((lw.expr(cond)?, lw.expr(value)?)),
            _ => None,
        };
        let plain = match pair {
            Some(_) => None,
            None => Some(lw.expr(arg)?),
        };
        if fallback.is_none() {
            alternatives.extend(pair);
            fallback = plain;
        }
    }
    Ok(Node::new(
        NodeKind::Select {
            alternatives: alternatives.into(),
            fallback: fallback.map(Box::new),
        },
        call.span,
    ))
}
