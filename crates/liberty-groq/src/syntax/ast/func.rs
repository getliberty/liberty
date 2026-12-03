//! Function calls, custom function declarations and the query root.

use super::expr::{Expr, Ident};
use crate::syntax::span::Span;

/// `name(args)` or `ns::name(args)`. Names are resolved in M1b.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FuncCall {
    pub(crate) namespace: Option<Ident>,
    pub(crate) name: Ident,
    pub(crate) args: Vec<Expr>,
    pub(crate) span: Span,
}

/// `fn ns::name($param) = body;`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FuncDecl {
    pub(crate) namespace: Ident,
    pub(crate) name: Ident,
    /// The single parameter's name without `$`; the span includes the `$`.
    pub(crate) param: Ident,
    pub(crate) body: Expr,
    pub(crate) span: Span,
}

/// A whole query: custom function declarations followed by one expression.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Program {
    pub(crate) decls: Vec<FuncDecl>,
    pub(crate) body: Expr,
}
