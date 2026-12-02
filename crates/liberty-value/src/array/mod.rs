//! Rope arrays: one flat shared slice, or a few views into shared chunks.

mod builder;
mod edit;
mod rope;

pub use builder::ArrayBuilder;
pub use rope::{Array, ArrayIter};
