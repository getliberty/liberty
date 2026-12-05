//! Creating patches: a port of the Go differ.

mod array;
mod differ;
mod draft;
mod object;
mod request;
mod string;
mod tree;

#[cfg(feature = "testing")]
pub use differ::{DiffOptions, DiffStats, create_patch_with_stats};
pub use differ::{WORK_PER_VALUE, create_double_patch, create_patch};
