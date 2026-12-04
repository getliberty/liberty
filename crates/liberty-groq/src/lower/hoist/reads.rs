//! What a subtree reads: which scopes (as seen from its own), whether it
//! scans documents, whether it reads a `Map`/`FlatMap` body's element.
//! "Scans" is narrower than `ir::reads_documents`: a `->` or
//! `releases::all()` reads documents by id but scans nothing, so it is no
//! subquery to share.
//! `O(nodes)` per subtree.

use super::walk::{Context, Position, for_each_child};
use crate::ir::{Node, NodeKind, node_kinds, spec};

/// The scopes a subtree reads, as a set of levels above its own scope:
/// bit `i` is the scope `i` levels up (bit 0 its own, `@`). Bit 63 also
/// stands for every level beyond, and stays set when seen from further
/// out (conservative: such a read is never dropped).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Levels(u64);

impl Levels {
    const FAR: u64 = 1 << 63;

    /// The scope `n` levels up.
    fn at(n: u32) -> Self {
        Self(1_u64 << n.min(63))
    }

    /// Reads no scope.
    pub(super) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Reads the node's own scope (`@`).
    pub(super) const fn reads_own(self) -> bool {
        self.0 & 1 != 0
    }

    /// Reads a scope above its own (`^`).
    pub(super) const fn reads_outer(self) -> bool {
        self.0 & !1 != 0
    }

    fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// As seen from `depth` scopes further out: the reads below drop.
    fn above(self, depth: u32) -> Self {
        Self(self.0.checked_shr(depth).unwrap_or(0) | (self.0 & Self::FAR))
    }
}

/// What a subtree reads.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Reads {
    pub(super) levels: Levels,
    /// Scans documents (`*` or an indexed filter over it).
    pub(super) scans: bool,
    /// Reads the element of an enclosing `Map`/`FlatMap` body.
    pub(super) element: bool,
}

impl Reads {
    fn join(self, other: Self) -> Self {
        Self {
            levels: self.levels.union(other.levels),
            scans: self.scans || other.scans,
            element: self.element || other.element,
        }
    }

    /// The reads of a child (in `cx`) as seen from its parent.
    fn seen_from_parent(self, cx: Context) -> Self {
        Self {
            levels: self.levels.above(cx.depth),
            element: self.element && cx.position != Position::Body,
            ..self
        }
    }
}

/// What `node` (in `cx`) reads, given its children's reads (each with the
/// context it is evaluated in).
pub(super) fn combine(node: &Node, cx: Context, children: &[(Reads, Context)]) -> Reads {
    children
        .iter()
        .fold(own_reads(node, cx), |acc, &(reads, child_cx)| {
            acc.join(reads.seen_from_parent(child_cx))
        })
}

/// What `node` (in `cx`) reads, without changing it.
pub(super) fn analyze(node: &mut Node, cx: Context) -> Reads {
    let mut children = Vec::new();
    for_each_child(node, cx, &mut |child, child_cx| {
        children.push((analyze(child, child_cx), child_cx));
    });
    combine(node, cx, &children)
}

/// What `node` reads itself, apart from its children.
fn own_reads(node: &Node, cx: Context) -> Reads {
    let scope = Reads {
        levels: Levels::at(0),
        ..Reads::default()
    };
    match &node.kind {
        NodeKind::This if cx.position != Position::Plain => Reads {
            element: true,
            ..Reads::default()
        },
        NodeKind::This => scope,
        NodeKind::Parent(n) => Reads {
            levels: Levels::at(*n),
            ..Reads::default()
        },
        NodeKind::Everything | NodeKind::Indexed { .. } => Reads {
            scans: true,
            ..Reads::default()
        },
        // An impure call may read the scope (`references()` reads `@`).
        NodeKind::Call { func, .. } => {
            if spec(*func).is_some_and(|spec| spec.pure) {
                Reads::default()
            } else {
                scope
            }
        }
        node_kinds!(
            NodeKind::Const(_),
            NodeKind::Param(_),
            NodeKind::Context(_),
            operators,
            NodeKind::Pipe { .. },
            steps,
            NodeKind::Deref { .. },
            NodeKind::ParamBracket { .. },
            NodeKind::Tuple(_),
            // A selector's predicates are its children (`walk`); an
            // invariant's node is its child.
            NodeKind::Selector(_),
            NodeKind::Invariant { .. },
            // An uncorrelated subquery: what it reads is its own.
            NodeKind::Shared { .. },
        ) => Reads::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::Levels;

    #[test]
    fn levels_drop_below_the_viewpoint_and_keep_far_reads() {
        let own_and_parent = Levels::at(0).union(Levels::at(1));
        assert!(own_and_parent.reads_own());
        assert_eq!(own_and_parent.above(1), Levels::at(0));
        assert!(own_and_parent.above(2).is_empty());
        let far = Levels::at(500);
        assert!(!far.above(200).is_empty());
        assert!(Levels::at(3).above(64).is_empty());
    }
}
