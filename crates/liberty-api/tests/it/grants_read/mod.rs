//! End-to-end HTTP tests for M5-G2a read grant enforcement:
//! query pushdown + residual filtering, doc fetch omission without existence
//! leaks, listen transitions, history reads, `/acl`, administrator-only
//! `explain` (SEC-9), addon dataset grant inheritance, and one evaluation
//! context for every surface (`one_context`).

mod content;
mod control;
pub(crate) mod fixture;
mod history_boundary;
mod listen_boundary;
mod one_context;
mod reads;
mod streaming;
