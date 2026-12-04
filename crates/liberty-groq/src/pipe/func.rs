//! Pipe functions (`base | order(…)`, `base | score(…)`) and their dispatch.

use super::{order, score};
use crate::Error;
use crate::GroqVersion;
use crate::eval::{Evaluator, Scope};
use crate::ir::Node;
use crate::semantics::{Direction, OrderRules};
use crate::source::DocumentSource;
use crate::syntax::Span;
use crate::value::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PipeFunc {
    Order(OrderRules),
    Score,
}

impl PipeFunc {
    /// This function as a query of `version` runs it.
    pub(crate) fn in_version(self, version: GroqVersion) -> Self {
        match (self, version) {
            (Self::Order(_), GroqVersion::Modern) => Self::Order(OrderRules::Modern),
            (Self::Order(_), GroqVersion::Legacy) => Self::Order(OrderRules::Legacy),
            (Self::Score, _) => Self::Score,
        }
    }
}

/// One pipe-function argument; an explicit `asc`/`desc` only in `order()`.
#[derive(Clone, Debug)]
pub(crate) enum PipeArg {
    Expr(Node),
    Ordered(Node, Direction),
}

impl PipeArg {
    pub(crate) fn node(&self) -> &Node {
        match self {
            Self::Expr(node) | Self::Ordered(node, _) => node,
        }
    }

    pub(crate) fn node_mut(&mut self) -> &mut Node {
        match self {
            Self::Expr(node) | Self::Ordered(node, _) => node,
        }
    }

    /// The direction an `order()` key sorts in.
    pub(crate) fn direction(&self) -> Direction {
        match self {
            Self::Expr(_) => Direction::Asc,
            Self::Ordered(_, direction) => *direction,
        }
    }
}

/// Evaluates `base | func(args)`.
pub(crate) fn call<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    base: &Node,
    func: PipeFunc,
    args: &[PipeArg],
    scope: &Scope<'_>,
    span: Span,
) -> Result<Value, Error> {
    match func {
        PipeFunc::Order(rules) => order::order(ev, base, args, rules, scope, span),
        PipeFunc::Score => score::score(ev, base, args, scope, span),
    }
}
