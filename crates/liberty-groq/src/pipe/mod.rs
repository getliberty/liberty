//! Pipe functions: `order()` and `score()`, the only places that
//! materialise a whole array.

mod func;
mod order;
mod score;
mod scored;
mod try_sort;

pub(crate) use func::{PipeArg, PipeFunc, call};
pub(crate) use order::{Sorter, leading};
pub(crate) use score::{Scorer, rank};
pub(crate) use scored::{Scored, scored, scored_mut};
