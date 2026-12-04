//! Which nodes `score()` scores structurally ([`scored`]): lowering never
//! folds or shares such a node in a scored position, because its value as
//! an expression is not its score (`true && true` scores 2, as in groq-js).
//! One classification serves both readers: evaluation borrows the node
//! ([`scored`]), lowering borrows it to fold its parts ([`scored_mut`]).

use crate::functions::GlobalFunc;
use crate::ir::{Func, Node, NodeKind, node_kinds};
use crate::semantics::{MatchPattern, MatchRules};

/// The parts of a node [`predicate_score`](super::predicate_score) scores
/// structurally, borrowed as `N` (`&Node` or `&mut Node`); `P` borrows the
/// pattern a `match` compiled at lowering the same way.
pub(crate) enum Scored<N, P> {
    /// `a && b`: both sides are scored.
    And(N, N),
    /// `a || b`: both sides are scored.
    Or(N, N),
    /// `boost(inner, amount)`: `inner` is scored, `amount` evaluated.
    Boost { inner: N, amount: N },
    /// `text match pattern`: both are evaluated.
    Match {
        text: N,
        pattern: N,
        compiled: P,
        rules: MatchRules,
    },
}

/// The one classification behind [`scored`] and [`scored_mut`], for a
/// `node` borrowed shared (`&`) or exclusively (`&mut`).
macro_rules! classify {
    ($node:expr, $($borrow:tt)+) => {
        match $($borrow)+ $node.kind {
            NodeKind::And(left, right) => Some(Scored::And(left, right)),
            NodeKind::Or(left, right) => Some(Scored::Or(left, right)),
            NodeKind::Match {
                text,
                pattern,
                compiled,
                rules,
            } => Some(Scored::Match {
                text,
                pattern,
                compiled,
                rules: *rules,
            }),
            NodeKind::Call {
                func: Func::Global(GlobalFunc::Boost),
                args,
                ..
            } => match $($borrow)+ **args {
                [inner, amount] => Some(Scored::Boost { inner, amount }),
                _ => None,
            },
            node_kinds!(
                NodeKind::Const(_),
                NodeKind::Param(_),
                NodeKind::This,
                NodeKind::Parent(_),
                NodeKind::Everything,
                NodeKind::Context(_),
                NodeKind::Array(_),
                NodeKind::Object(_),
                NodeKind::Unary(..),
                NodeKind::Binary(..),
                NodeKind::Not(_),
                NodeKind::InRange { .. },
                NodeKind::Call { .. },
                NodeKind::Select { .. },
                NodeKind::Pipe { .. },
                steps,
                NodeKind::Deref { .. },
                NodeKind::ParamBracket { .. },
                NodeKind::Selector(_),
                NodeKind::Tuple(_),
                NodeKind::Shared { .. },
                NodeKind::Invariant { .. },
                NodeKind::Indexed { .. },
            ) => None,
        }
    };
}

/// How [`predicate_score`](super::predicate_score) scores `node`: `None`
/// when it scores it as a plain condition (1 when exactly `true`). `boost()`
/// has two arguments (lowering checks its arity); a call with any other
/// count is not scored structurally.
#[inline]
pub(crate) fn scored(node: &Node) -> Option<Scored<&Node, &Option<MatchPattern>>> {
    classify!(node, &)
}

/// [`scored`] for lowering, which folds the parts in place.
pub(crate) fn scored_mut(node: &mut Node) -> Option<Scored<&mut Node, &mut Option<MatchPattern>>> {
    classify!(node, &mut)
}
