//! Binary operators: a surface operator becomes the IR operator of the
//! query's GROQ version, chosen once here.

use crate::GroqVersion;
use crate::functions::UnsupportedFunc;
use crate::ir::{Func, Node, NodeKind};
use crate::semantics::{BinaryOp, LogicOp, MatchRules, Operator};
use crate::syntax::ast;
use crate::value::Value;

/// `lhs op rhs` in `version`.
pub(super) fn binary(
    version: GroqVersion,
    op: ast::BinaryOp,
    lhs: Box<Node>,
    rhs: Box<Node>,
) -> NodeKind {
    let op = match op {
        ast::BinaryOp::Or => return logic(version, LogicOp::Or, lhs, rhs),
        ast::BinaryOp::And => return logic(version, LogicOp::And, lhs, rhs),
        ast::BinaryOp::Match => return text_match(version, lhs, rhs),
        ast::BinaryOp::Eq => BinaryOp::Equal,
        ast::BinaryOp::NotEq => BinaryOp::NotEqual,
        ast::BinaryOp::Lt => BinaryOp::Less,
        ast::BinaryOp::LtEq => BinaryOp::LessOrEqual,
        ast::BinaryOp::Gt => BinaryOp::Greater,
        ast::BinaryOp::GtEq => BinaryOp::GreaterOrEqual,
        ast::BinaryOp::In => BinaryOp::In,
        ast::BinaryOp::Add => BinaryOp::Add,
        ast::BinaryOp::Sub => BinaryOp::Subtract,
        ast::BinaryOp::Mul => BinaryOp::Multiply,
        ast::BinaryOp::Div => BinaryOp::Divide,
        ast::BinaryOp::Mod => BinaryOp::Remainder,
        ast::BinaryOp::Pow => BinaryOp::Power,
    };
    let op = match version {
        GroqVersion::Modern => Operator::Modern(op),
        GroqVersion::Legacy => Operator::Legacy(op),
    };
    NodeKind::Binary(op, lhs, rhs)
}

/// `lhs match rhs`. A right-hand side `text::query(q)` matches `q` with
/// Sanity's search syntax ([`MatchRules::TextQuery`]); the call itself is
/// not evaluated, so `text::query` anywhere else stays unsupported.
fn text_match(version: GroqVersion, lhs: Box<Node>, rhs: Box<Node>) -> NodeKind {
    if let NodeKind::Call {
        func: Func::Unsupported(UnsupportedFunc::TextQuery),
        args,
        ..
    } = &rhs.kind
        && let [query] = &**args
    {
        return NodeKind::Match {
            text: lhs,
            pattern: Box::new(query.clone()),
            compiled: None,
            rules: MatchRules::TextQuery,
        };
    }
    NodeKind::Match {
        text: lhs,
        pattern: rhs,
        compiled: None,
        rules: match version {
            GroqVersion::Modern => MatchRules::Modern,
            GroqVersion::Legacy => MatchRules::Legacy,
        },
    }
}

/// `lhs && rhs` / `lhs || rhs`. GROQ 1.x short-circuits (`And`/`Or`).
/// Legacy GROQ is
/// strict, except that a literal boolean operand simplifies first: the
/// neutral one (`true &&`, `|| false`) yields the other operand as it is
/// (`true && 1` is `1`), the dominant one (`false &&`, `|| true`) yields
/// itself.
fn logic(version: GroqVersion, op: LogicOp, lhs: Box<Node>, rhs: Box<Node>) -> NodeKind {
    if version == GroqVersion::Modern {
        return match op {
            LogicOp::And => NodeKind::And(lhs, rhs),
            LogicOp::Or => NodeKind::Or(lhs, rhs),
        };
    }
    let dominant = op == LogicOp::Or;
    for (literal, other) in [(&lhs, &rhs), (&rhs, &lhs)] {
        match literal.as_const().and_then(Value::as_bool) {
            Some(value) if value == dominant => return NodeKind::Const(Value::Bool(value)),
            Some(_) => return other.kind.clone(),
            None => {}
        }
    }
    NodeKind::Binary(Operator::LegacyLogic(op), lhs, rhs)
}
