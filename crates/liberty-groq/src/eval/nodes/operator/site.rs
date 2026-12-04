//! [`Site`]: the identity per-evaluation caches key on.

use crate::ir::Node;

/// Where an access or an operator is written: the address of its node in
/// the tree being evaluated, which does not move or change during the
/// evaluation. The one identity per-evaluation caches key on
/// (`member::Members`, `operand::AttributeHints`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Site(pub(super) usize);

impl Site {
    pub(crate) fn of(node: &Node) -> Self {
        Self(std::ptr::from_ref(node).addr())
    }

    pub(crate) fn address(self) -> usize {
        self.0
    }
}
