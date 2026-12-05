//! The mutator path language: tokens, syntax tree, parser and printer.
//!
//! Ported from `@sanity/mutator` 6.26.0, MIT; see `THIRD-PARTY-NOTICES`.

mod ast;
mod filter;
mod lexer;
mod parser;
mod print;
mod segments;
pub(crate) mod split;
mod token;

pub use ast::{
    Comparator, Constraint, ConstraintTarget, Expr, Literal, Path, Range, Test,
    is_mutable_document_expr,
};
pub use lexer::tokenize;
pub(crate) use print::to_path;
pub use segments::segments_to_path;
pub use token::{Quote, SymbolClass, Token, TokenKind};
