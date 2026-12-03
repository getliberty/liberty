//! Expressions of the surface AST.
//!
//! The surface AST mirrors the source: traversal chains stay as nested postfix
//! nodes (lowering them into map/flat-map form is M1b) and brackets stay
//! unclassified until constant folding decides between index, attribute and
//! filter.

use super::func::FuncCall;
use super::object::{ArrayElement, ObjectEntry};
use crate::semantics::Direction;
use crate::syntax::span::Span;

/// An expression and the source text it was parsed from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Expr {
    pub(crate) kind: ExprKind,
    pub(crate) span: Span,
}

/// A name in the source: attribute, function, namespace or parameter name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ident {
    pub(crate) name: Box<str>,
    pub(crate) span: Span,
}

/// `lo..hi` (inclusive) or `lo...hi` (exclusive), in slices and `in`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Range {
    pub(crate) lo: Box<Expr>,
    pub(crate) hi: Box<Expr>,
    pub(crate) inclusive: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ExprKind {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A numeric literal; GROQ numbers are IEEE 754 doubles.
    Number(f64),
    /// A string literal with escapes decoded.
    Str(Box<str>),
    /// `[a, ...b]`.
    Array(Vec<ArrayElement>),
    /// `{a, "k": v, ...x, cond => {..}}`.
    Object(Vec<ObjectEntry>),
    /// `*`.
    Everything,
    /// `@`.
    This,
    /// `^` (1), `^.^` (2), …
    Parent(u32),
    /// `$name`, holding `name`.
    Param(Box<str>),
    /// A bare identifier: an attribute of `@`.
    ThisAttr(Box<str>),
    /// `(e)`.
    Group(Box<Expr>),
    /// `(a, b, ...)`: only meaningful as a `diff::` selector.
    Tuple(Vec<Expr>),
    /// `name(args)` or `ns::name(args)`.
    Call(FuncCall),
    /// `base | name(args)`.
    PipeCall {
        base: Box<Expr>,
        call: FuncCall,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// `base in lo..hi` / `base in lo...hi`.
    InRange {
        base: Box<Expr>,
        range: Range,
    },
    /// `e asc` / `e desc`: only valid as a pipe-function argument.
    Order {
        dir: Direction,
        base: Box<Expr>,
    },
    /// `cond => value`: only valid as a function argument or object entry.
    Pair {
        cond: Box<Expr>,
        value: Box<Expr>,
    },
    /// `base.name`.
    Attr {
        base: Box<Expr>,
        name: Ident,
    },
    /// `base[]`.
    ArrayTraversal(Box<Expr>),
    /// `base[e]`: element access, attribute access or filter.
    Bracket {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    /// `base[lo..hi]` / `base[lo...hi]`.
    Slice {
        base: Box<Expr>,
        range: Range,
    },
    /// `base{..}` / `base|{..}`.
    Projection {
        base: Box<Expr>,
        entries: Vec<ObjectEntry>,
    },
    /// `base->` / `base->name`.
    Deref {
        base: Box<Expr>,
        attr: Option<Ident>,
    },
    /// `base.(selector)`: a nested `diff::` selector (a group or tuple).
    Nested {
        base: Box<Expr>,
        selector: Box<Expr>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr)]
pub(crate) enum UnaryOp {
    /// `+e`.
    #[strum(serialize = "+")]
    Pos,
    /// `-e`.
    #[strum(serialize = "-")]
    Neg,
    /// `!e`.
    #[strum(serialize = "!")]
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr)]
pub(crate) enum BinaryOp {
    #[strum(serialize = "||")]
    Or,
    #[strum(serialize = "&&")]
    And,
    #[strum(serialize = "==")]
    Eq,
    #[strum(serialize = "!=")]
    NotEq,
    #[strum(serialize = "<")]
    Lt,
    #[strum(serialize = "<=")]
    LtEq,
    #[strum(serialize = ">")]
    Gt,
    #[strum(serialize = ">=")]
    GtEq,
    #[strum(serialize = "in")]
    In,
    #[strum(serialize = "match")]
    Match,
    #[strum(serialize = "+")]
    Add,
    #[strum(serialize = "-")]
    Sub,
    #[strum(serialize = "*")]
    Mul,
    #[strum(serialize = "/")]
    Div,
    #[strum(serialize = "%")]
    Mod,
    #[strum(serialize = "**")]
    Pow,
}

impl UnaryOp {
    #[cfg(test)]
    pub(crate) fn as_str(self) -> &'static str {
        self.into()
    }
}

impl BinaryOp {
    pub(crate) fn as_str(self) -> &'static str {
        self.into()
    }
}

impl Expr {
    pub(crate) const fn new(kind: ExprKind, span: Span) -> Self {
        Self { kind, span }
    }
}

impl Ident {
    pub(crate) fn new(name: &str, span: Span) -> Self {
        Self {
            name: name.into(),
            span,
        }
    }
}
