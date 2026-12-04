//! The synchronous tree-walking evaluator over the IR.
//!
//! - `evaluator`: the [`Evaluator`] and its state; `dispatch`: its
//!   evaluation of every node kind; `stream`: streaming array-valued nodes
//!   to a [`Sink`];
//! - `nodes`: the evaluation of each node family;
//! - `reuse`: shared uncorrelated subqueries;
//! - `join`: correlated subqueries: `Invariant` cells and indexed filters
//!   (hash joins);
//! - `pushdown`: the filter and slice a scan of `*` asks its source for;
//! - `charge`: the budget every limit is counted in; `context`, `scope`:
//!   what an evaluation reads; `cutoff`: [`Cutoff`], the one deadline.

mod charge;
mod context;
mod cutoff;
mod dispatch;
mod evaluator;
mod join;
mod nodes;
mod params;
mod pushdown;
mod reuse;
mod scope;
mod stream;

pub(crate) use charge::{
    Budget, Held, OutputMark, Shape, compared_bytes, probe_bytes, read_steps, text_bytes,
    work_steps,
};
pub use context::{Caller, Deadline, EvalContext, SanityScope};
pub use cutoff::{CancelOnDrop, Cutoff};
pub(crate) use evaluator::Evaluator;
pub(crate) use nodes::deref::{
    ChunkBuffer as DerefChunkBuffer, Consumer as DerefConsumer, prefetch as deref_prefetch,
    resolve as resolve_deref,
};
pub(crate) use nodes::object::{Literal, build_array, build_object};
pub(crate) use nodes::operator::{Site, member, operand::operand};
pub(crate) use nodes::position::{
    position as resolve_element_position, slice_bounds, streams as node_streams,
};
pub(crate) use params::{BoundParams, MATCH_DIALECTS, match_dialect_index};
pub(crate) use pushdown::OrderedScan;
pub(crate) use reuse::held_bytes;
pub(crate) use scope::Scope;
pub(crate) use stream::{Flow, Sink};
