//! Applying a patch: a small stack machine over the left document.

mod array;
mod depth;
mod input;
mod machine;
mod object;
mod output;
mod slice;

pub use machine::apply_patch;
