//! The plan step (P) of a commit, without I/O of its own: the read rows
//! parsed, the transaction planned by `liberty_mutate::plan_transaction`
//! and encoded as the `commit_txn` arguments. Synchronous, so the commit
//! runs it inline or in `spawn_blocking` (W4 brief §3.2).
//!
//! # Modules
//!
//! - `planner`: one planning pass, from read rows to `commit_txn` arguments.
//! - `actions`: an actions request expanded, planned and logged.
//! - `release`: release actions planning hook (M5-F1; R2 fills it).
//! - `variant`: content variant batch read-set derivation, family locks, and planning (M5-V2).
//! - `source`: the `TxnSource` planning reads documents through.
//! - `select`: query selections over a snapshot, the transaction laid over it.
//! - `ids`: generated document ids and array keys.
//! - `encode`: the plan as `commit_txn` arguments, and what is refused first.
//! - `effects`: the mendoza effects of each write.
//! - `executed`: the mutations as executed, for the log.

mod actions;
mod effects;
mod encode;
mod executed;
mod ids;
mod planner;
mod release;
mod select;
mod source;
mod variant;

pub(crate) use encode::CommitArgs;
pub use ids::{new_document_id, new_transaction_id};
pub(crate) use planner::{PlanInput, Planned, plan};
pub(crate) use release::{ReleasePlanInput, group_release_rows, plan_release_commit};
pub(crate) use select::Selector;
pub(crate) use source::Selections;
pub(crate) use variant::{VariantReadSet, variant_read_set};
