//! The lexical scopes around the expression being lowered (filters and
//! projections), and what `^` means inside them.

use super::Lowerer;
use crate::GroqVersion;
use crate::ir::NodeKind;

/// A construct that opens a scope (binds `@`), as written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LexicalScope {
    /// A bracket (`a[…]`) or pipe-function arguments.
    Filter,
    /// A projection's entries (`a{…}`).
    Projection,
}

impl Lowerer<'_> {
    /// `f` lowered inside a scope of `kind`.
    pub(crate) fn within<T>(&mut self, kind: LexicalScope, f: impl FnOnce(&mut Self) -> T) -> T {
        self.scopes.push(kind);
        let lowered = f(self);
        self.scopes.pop();
        lowered
    }

    /// `^` (`n` levels up). Legacy GROQ has one parent, found lexically: in a projection it
    /// is the projected value itself, anywhere else the enclosing scope's
    /// value, however many `^` are chained.
    pub(super) fn parent(&self, n: u32) -> NodeKind {
        match (self.version, self.scopes.last()) {
            (GroqVersion::Modern, _) => NodeKind::Parent(n),
            (GroqVersion::Legacy, Some(LexicalScope::Projection)) => NodeKind::This,
            (GroqVersion::Legacy, _) => NodeKind::Parent(1),
        }
    }
}
