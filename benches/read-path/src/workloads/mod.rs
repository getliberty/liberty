//! The workloads of the benchmark: [`catalog`] lists them with their
//! budgets, [`request`] draws their requests from the generated data.

mod catalog;
mod request;

pub(crate) use catalog::{WORKLOADS, Workload};
pub(crate) use request::{Plan, Request, draw};
