//! The hoisting pass: wraps the outermost uncorrelated subqueries in a
//! per-element context in `NodeKind::Shared`, the outermost `@`-free
//! subexpressions of filter predicates in `NodeKind::Invariant`, and marks
//! per-element `*[…]` filters with indexable leading conjuncts as
//! `NodeKind::Indexed`.

use super::probe::{plan, probe};
use super::reads::{Reads, combine};
use super::walk::{Context, for_each_child};
use crate::ir::{Node, NodeKind};

/// Which rewrites the pass makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Hoisting {
    /// `Shared` and `Invariant` (`Sharing::On`).
    pub(crate) share: bool,
    /// `Indexed` (`Indexing::On`).
    pub(crate) index: bool,
}

/// Rewrites `root` as `hoisting` says, numbering each kind's slots from 0.
pub(crate) fn hoist(root: &mut Node, hoisting: Hoisting) {
    let mut pass = Pass {
        hoisting,
        shared: 0,
        invariants: 0,
        indexed: 0,
    };
    pass.visit(root, Context::default());
}

/// How a node is wrapped where it sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wrap {
    Shared,
    Invariant,
}

struct Pass {
    hoisting: Hoisting,
    /// The next slot of each kind.
    shared: usize,
    invariants: usize,
    indexed: usize,
}

impl Pass {
    /// Visits `node` in `cx`; wraps qualifying children unless `node`
    /// itself qualifies (its parent then wraps it whole), and marks it
    /// `Indexed` if it can be. Returns what `node` reads. `O(nodes)`, plus
    /// the size of each indexed filter's key terms.
    fn visit(&mut self, node: &mut Node, cx: Context) -> Reads {
        let mut children = Vec::new();
        for_each_child(node, cx, &mut |child, child_cx| {
            children.push((self.visit(child, child_cx), child_cx));
        });
        let reads = combine(node, cx, &children);
        if self.wrap(node, reads, cx).is_none() {
            let mut children = children.into_iter();
            for_each_child(node, cx, &mut |child, child_cx| {
                if let Some((reads, _)) = children.next()
                    && let Some(wrap) = self.wrap(child, reads, child_cx)
                {
                    self.apply(child, wrap);
                }
            });
        }
        // Whether sharing wraps it or not: indexing never depends on it.
        if self.hoisting.index && cx.per_element && !cx.frozen {
            self.index(node);
        }
        reads
    }

    /// How `node`, reading `reads`, is wrapped where it sits (`cx`).
    fn wrap(&self, node: &Node, reads: Reads, cx: Context) -> Option<Wrap> {
        if !self.hoisting.share || !cx.per_element || cx.frozen || !wrappable(node) {
            return None;
        }
        if reads.levels.is_empty() && !reads.element && reads.scans {
            return Some(Wrap::Shared);
        }
        let invariant = cx.predicate
            && !reads.levels.is_empty()
            && !reads.levels.reads_own()
            && !reads.element
            && !cheap(node);
        invariant.then_some(Wrap::Invariant)
    }

    fn apply(&mut self, node: &mut Node, wrap: Wrap) {
        let span = node.span;
        let inner = Box::new(std::mem::replace(
            node,
            Node::new(NodeKind::Everything, span),
        ));
        let kind = match wrap {
            Wrap::Shared => NodeKind::Shared {
                slot: next(&mut self.shared),
                node: inner,
            },
            Wrap::Invariant => NodeKind::Invariant {
                slot: next(&mut self.invariants),
                node: inner,
            },
        };
        *node = Node::new(kind, span);
    }

    /// Marks `*[predicate]` `Indexed` when its leading conjuncts can be
    /// planned (`probe`).
    fn index(&mut self, node: &mut Node) {
        let NodeKind::Filter { base, predicate } = &mut node.kind else {
            return;
        };
        if !matches!(base.kind, NodeKind::Everything) {
            return;
        }
        let Some(plan) = plan(predicate) else {
            return;
        };
        let span = predicate.span;
        let predicate =
            std::mem::replace(predicate, Box::new(Node::new(NodeKind::Everything, span)));
        let probe = probe(*predicate, plan);
        node.kind = NodeKind::Indexed {
            slot: next(&mut self.indexed),
            probe: Box::new(probe),
        };
    }
}

/// The current value of `counter`, which then counts on.
fn next(counter: &mut usize) -> usize {
    let slot = *counter;
    *counter += 1;
    slot
}

/// Whether `node` may be wrapped at all. A bare `*` is the source's job
/// (nothing would be saved); a `Selector` is a path pattern its `diff::`
/// call reads by shape, not a value: only expressions inside it may be.
fn wrappable(node: &Node) -> bool {
    !matches!(
        node.kind,
        NodeKind::Everything
            | NodeKind::Shared { .. }
            | NodeKind::Invariant { .. }
            | NodeKind::Selector(_)
    )
}

/// Whether `node` costs no more to evaluate than a cell costs to reuse: a
/// constant, a parent, or attributes read from a parent (`^._id`).
fn cheap(node: &Node) -> bool {
    match &node.kind {
        NodeKind::Const(_) | NodeKind::Param(_) | NodeKind::Parent(_) => true,
        NodeKind::AttributeAccess { base, .. } => cheap(base),
        _ => false,
    }
}
