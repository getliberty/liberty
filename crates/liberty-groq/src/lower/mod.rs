//! Surface AST → IR: name resolution, validation, traversal composition,
//! constant folding, custom-function inlining and parameter binding.

mod bind;
mod bracket;
mod call;
mod custom;
mod deferred;
pub(crate) mod expr;
mod fold;
mod hoist;
mod select;
mod selector;
mod traversal;

pub(crate) use bind::bind;
pub(crate) use expr::{LexicalScope, Lowerer, lower};
pub(crate) use fold::Folding;
