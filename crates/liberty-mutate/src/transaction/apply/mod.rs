//! Applying mutations to the view.
//!
//! - `planner`: the planning state and the rule of each mutation kind.
//! - `select`: the documents a mutation's target names, read into the view.

mod planner;
mod select;

pub(crate) use planner::Planner;
