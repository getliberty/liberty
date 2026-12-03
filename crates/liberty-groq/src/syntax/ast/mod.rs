//! The surface AST: a spanned, source-shaped tree of a GROQ query.

mod expr;
mod func;
mod object;
#[cfg(test)]
pub(crate) mod sexpr;

pub(crate) use expr::{BinaryOp, Expr, ExprKind, Ident, Range, UnaryOp};
pub(crate) use func::{FuncCall, FuncDecl, Program};
pub(crate) use object::{ArrayElement, EntryKind, ObjectEntry};
