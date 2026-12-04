//! Walking a node's direct children, always in the same order: what folding,
//! binding, hoisting and the read analysis build their passes on.

use super::node::{Node, NodeKind, ObjectItem};

impl Node {
    /// Calls `f` on every direct child expression, stopping at the first error.
    pub(crate) fn try_for_each_child_mut<E>(
        &mut self,
        f: &mut dyn FnMut(&mut Node) -> Result<(), E>,
    ) -> Result<(), E> {
        match &mut self.kind {
            NodeKind::Const(_)
            | NodeKind::Param(_)
            | NodeKind::This
            | NodeKind::Parent(_)
            | NodeKind::Everything
            | NodeKind::Context(_) => Ok(()),
            NodeKind::Array(items) => items.iter_mut().try_for_each(|item| f(&mut item.value)),
            NodeKind::Object(items) => ObjectItem::try_for_each_in_mut(items, f),
            NodeKind::Projection { base, object, .. } => {
                f(base)?;
                ObjectItem::try_for_each_in_mut(object, f)
            }
            NodeKind::Unary(_, base)
            | NodeKind::Not(base)
            | NodeKind::AttributeAccess { base, .. }
            | NodeKind::ElementAccess { base, .. }
            | NodeKind::Slice { base, .. }
            | NodeKind::Deref { base }
            | NodeKind::ArrayCoerce(base)
            | NodeKind::Shared { node: base, .. }
            | NodeKind::Invariant { node: base, .. } => f(base),
            NodeKind::Binary(_, a, b)
            | NodeKind::And(a, b)
            | NodeKind::Or(a, b)
            | NodeKind::Match {
                text: a,
                pattern: b,
                ..
            }
            | NodeKind::Filter {
                base: a,
                predicate: b,
            }
            | NodeKind::Map {
                base: a, body: b, ..
            }
            | NodeKind::FlatMap { base: a, body: b }
            | NodeKind::ParamBracket { base: a, index: b } => {
                [a, b].into_iter().try_for_each(|n| f(n))
            }
            NodeKind::InRange { base, lo, hi, .. } => {
                [base, lo, hi].into_iter().try_for_each(|n| f(n))
            }
            NodeKind::Call { args, .. } | NodeKind::Tuple(args) => args.iter_mut().try_for_each(f),
            NodeKind::Select {
                alternatives,
                fallback,
            } => try_for_each_select_mut(alternatives, fallback.as_deref_mut(), f),
            NodeKind::Pipe { base, args, .. } => try_for_each_pipe_mut(base, args, f),
            NodeKind::Selector(sel) => sel.try_for_each_predicate_mut(&mut |pred, _| f(pred)),
            NodeKind::Indexed { probe, .. } => probe.conjuncts.iter_mut().try_for_each(f),
        }
    }

    /// Whether every direct child expression satisfies `test`.
    pub(crate) fn all_children(&mut self, test: &dyn Fn(&Node) -> bool) -> bool {
        self.try_for_each_child_mut(&mut |child| if test(child) { Ok(()) } else { Err(()) })
            .is_ok()
    }
}

/// The children of `select(…)`: each alternative's condition and value, in
/// order, then the fallback.
fn try_for_each_pipe_mut<E>(
    base: &mut Node,
    args: &mut [crate::pipe::PipeArg],
    f: &mut dyn FnMut(&mut Node) -> Result<(), E>,
) -> Result<(), E> {
    f(base)?;
    args.iter_mut().try_for_each(|arg| f(arg.node_mut()))
}

fn try_for_each_select_mut<E>(
    alternatives: &mut [(Node, Node)],
    fallback: Option<&mut Node>,
    f: &mut dyn FnMut(&mut Node) -> Result<(), E>,
) -> Result<(), E> {
    for (cond, value) in alternatives.iter_mut() {
        f(cond)?;
        f(value)?;
    }
    fallback.map_or(Ok(()), &mut *f)
}

impl ObjectItem {
    /// Calls `f` on every node of every item in `items`, in order.
    fn try_for_each_in_mut<E>(
        items: &mut [Self],
        f: &mut dyn FnMut(&mut Node) -> Result<(), E>,
    ) -> Result<(), E> {
        items
            .iter_mut()
            .try_for_each(|item| item.try_for_each_node_mut(f))
    }

    pub(crate) fn try_for_each_node_mut<E>(
        &mut self,
        f: &mut dyn FnMut(&mut Node) -> Result<(), E>,
    ) -> Result<(), E> {
        match self {
            Self::Attribute { value, .. } | Self::Splat(value) => f(value),
            Self::ConditionalSplat { cond, value } => {
                f(cond)?;
                f(value)
            }
        }
    }
}
