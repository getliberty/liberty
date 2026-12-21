//! The `diff::` namespace and the selector machinery `delta::` shares.

mod changed;
mod func;
mod key_path;
mod selection;
mod selector;

pub(crate) use changed::{changed_any, changed_only};
pub(crate) use func::{DiffFunc, DiffLib, selector_of};
