//! Array elements and object entries (also used by projections).

use super::expr::Expr;
use crate::syntax::span::Span;

/// One element of an array literal; `...value` when `splat`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ArrayElement {
    pub(crate) value: Expr,
    pub(crate) splat: bool,
    pub(crate) span: Span,
}

/// One entry of an object literal or projection.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ObjectEntry {
    pub(crate) kind: EntryKind,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum EntryKind {
    /// `expr`: the key is derived from the expression (`title`, `author->name`).
    Implicit(Expr),
    /// `"key": value`.
    Keyed {
        key: Box<str>,
        key_span: Span,
        value: Expr,
    },
    /// `...value`, or bare `...` (splat `@`) when `None`.
    Splat(Option<Expr>),
    /// `cond => value`: splat `value` when `cond` is true.
    ConditionalSplat { cond: Expr, value: Expr },
}
