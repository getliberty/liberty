//! Expressions: surface AST → IR, with the validation that does not depend
//! on parameter values. [`Lowerer`] walks the tree; operators, objects and
//! the lexical scopes around an expression each have their own file.

mod binary;
pub(crate) mod lowerer;
mod object;
mod scope;

pub(crate) use lowerer::{Lowerer, lower};
pub(crate) use scope::LexicalScope;
