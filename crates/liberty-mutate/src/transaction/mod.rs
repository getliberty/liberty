//! Transactions: the mutations of one `/data/mutate` request (or the
//! mutations document actions expand to) planned against the documents
//! they touch, without I/O. The store reads the documents, calls
//! [`plan_transaction`] and writes the plan's writes atomically.
//!
//! - `mutation`: the typed mutations.
//! - `document`: the document bodies creates carry, client or derived.
//! - `source`: the port documents and query selections are read through.
//! - `view`: the touched documents, original and current, by id.
//! - `plan`: the entry point, its context and the plan it returns.
//! - `apply`: the rule of each mutation kind.
//! - `system_fields`: `_id`, `_rev`, `_createdAt`, `_updatedAt`.
//! - `ids`: generated document ids and array keys.
//! - `error`: why a transaction cannot be planned.
//! - `wire`: mutation objects of a request decoded into typed mutations.

mod apply;
mod document;
mod error;
mod ids;
mod mutation;
mod plan;
mod source;
mod system_fields;
mod view;
mod wire;

pub(crate) use document::check_type;
pub use document::{Document, InvalidDocument, NewDocument, NewId, TimeField};
pub use error::{MutationError, MutationErrorKind, RevisionMismatch, TxnError};
pub use ids::{ArrayKeys, IdGenerator};
pub use mutation::{Delete, DeleteHistory, Mutation};
pub use plan::{DocumentWrite, MutationResult, Operation, TxnContext, TxnPlan, plan_transaction};
pub use source::{StoredDocument, Touched, TxnSource, TxnView};
pub(crate) use system_fields::{StripSet, copy_without_fields};
pub use wire::{
    MutationDecodeError, MutationDecodeErrorKind, decode_action_patch, decode_mutations,
    decode_patch_ops,
};
