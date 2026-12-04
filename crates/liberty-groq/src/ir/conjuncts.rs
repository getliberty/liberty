//! The operands of a top-level `&&` chain, in evaluation order: what scan
//! pushdown (`eval::pushdown`) and join planning (`lower::hoist::probe`)
//! split a filter's predicate into. `O(conjuncts)`.

use super::{Node, NodeKind};

impl Node {
    /// The conjuncts of this node: itself unless it is an `&&`.
    pub(crate) fn conjuncts(&self) -> Vec<&Self> {
        let mut out = Vec::new();
        self.push_conjuncts(&mut out);
        out
    }

    /// [`Node::conjuncts`], taking them.
    pub(crate) fn into_conjuncts(self) -> Vec<Self> {
        let mut out = Vec::new();
        self.push_owned_conjuncts(&mut out);
        out
    }

    fn push_conjuncts<'n>(&'n self, out: &mut Vec<&'n Self>) {
        if let NodeKind::And(left, right) = &self.kind {
            left.push_conjuncts(out);
            right.push_conjuncts(out);
        } else {
            out.push(self);
        }
    }

    fn push_owned_conjuncts(self, out: &mut Vec<Self>) {
        match self.kind {
            NodeKind::And(left, right) => {
                left.push_owned_conjuncts(out);
                right.push_owned_conjuncts(out);
            }
            kind => out.push(Self::new(kind, self.span)),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ir::{Node, NodeKind};
    use crate::syntax::Span;
    use crate::value::Value;

    fn leaf(n: f64) -> Node {
        Node::new(NodeKind::Const(Value::number(n)), Span::default())
    }

    fn and(left: Node, right: Node) -> Node {
        Node::new(
            NodeKind::And(Box::new(left), Box::new(right)),
            Span::default(),
        )
    }

    #[test]
    fn a_nested_chain_splits_in_evaluation_order() {
        let chain = and(and(leaf(1.0), leaf(2.0)), and(leaf(3.0), leaf(4.0)));
        let borrowed: Vec<_> = chain
            .conjuncts()
            .iter()
            .map(|c| c.as_const().cloned())
            .collect();
        let owned: Vec<_> = chain
            .into_conjuncts()
            .iter()
            .map(|c| c.as_const().cloned())
            .collect();
        let expected: Vec<_> = (1..=4).map(|n| Some(Value::number(f64::from(n)))).collect();
        assert_eq!(borrowed, expected);
        assert_eq!(owned, expected);
    }
}
