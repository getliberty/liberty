//! The evaluation IR and the function table.
//!
//! - `node`: the IR itself ([`Node`], [`NodeKind`]), what lowering builds and
//!   evaluation walks; `children`: a node's direct children, in order; `conjuncts`: a predicate's `&&` operands;
//!   `attr_path`: a node as a plain attribute path;
//! - `func`, `spec`: the function table (one row per built-in) and its
//!   shapes; `cost_cases` (tests) checks every row pays for its input;
//! - `dialect`: the per-node choices between GROQ 1.x and legacy GROQ;
//! - `probe`: the decorrelation plan of an indexed filter (`eval::join`);
//! - `selector`: the attribute paths of `diff::`/`delta::` selectors;
//! - `reads`: how a lowered query reads documents.

mod attr_path;
mod children;
mod conjuncts;
#[cfg(test)]
mod cost_cases;
mod dialect;
mod func;
mod node;
mod probe;
mod reads;
mod selector;
mod spec;

pub(crate) use attr_path::deref_paths;
pub(crate) use dialect::{NestedElement, NonObject, NullAttribute};
pub(crate) use func::{namespace_exists, resolve, resolve_pipe, spec};
pub(crate) use node::{ArrayItem, ContextKey, Ir, Node, NodeKind, ObjectItem, node_kinds};
pub(crate) use probe::{KeyTest, Probe, Side, Term};
pub use reads::DocumentReads;
pub(crate) use reads::{ParamSlot, query_facts};
pub(crate) use selector::Selector;
pub use spec::Arity;
pub(crate) use spec::{CallSite, Func, FuncSpec};
