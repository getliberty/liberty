//! The write path D* (decision 2026-12-04-m2-write-path-provisional): plan
//! a transaction over the documents it names, commit it with
//! `liberty_write.commit_txn`, sequence it later (`crate::log`). Human
//! review: transactions and concurrency.
//!
//! # Modules
//!
//! - `authorize`: write-grant authorization hook invoked once per plan (M5-F1/G2b).
//! - `options`: [`CommitMode`], whether a commit writes.
//! - `request`: [`CommitRequest`], [`CommitBody`], [`MutationBatch`],
//!   [`ActionBatch`], [`ReleaseBatch`], [`VariantBatch`], [`Author`]: what to commit.
//! - `outcome`: [`CommitOutcome`], [`CommitReceipt`]: what a commit did.
//! - `error`: [`CommitError`], [`InvalidWrite`]: why it failed.
//! - `commit`: the commit loop (read, write, C2 rules, retries).
//! - `plan`: planning and encoding, without I/O of its own.
//! - `pool`: [`CommitPool`], caching `(pid, backend_start)` per write connection.
//! - `session`: the write and sequencer pools and their settings.

mod authorize;
mod commit;
mod error;
mod options;
mod outcome;
mod plan;
mod pool;
mod request;
mod session;

pub use authorize::WriteGrants;
pub(crate) use authorize::{
    GrantAuthorizer, PurgeScope, WriteAuthorizer, deny_dataset_write, locate_denied_purge,
    precheck_commit, precheck_release, precheck_unarchive_doc,
};
pub(crate) use commit::{
    CommitBytes, Landing, LockedWrite, Member, OnLockTimeout, Read, ReadSet, StoredRow, TxEnd,
    TxStep, Writer, parse_rows, read,
};
pub use error::{CommitError, InvalidWrite};
pub use options::CommitMode;
pub use outcome::{CommitOutcome, CommitReceipt};
pub(crate) use plan::{
    CommitArgs, Planned, ReleasePlanInput, group_release_rows, plan_release_commit,
};
pub use plan::{new_document_id, new_transaction_id};
pub(crate) use pool::{CommitPool, FromPoolError, WriteConn};
pub use request::{
    ActionBatch, Author, CommitBody, CommitRequest, MutationBatch, ReleaseBatch, VariantBatch,
};
pub use session::COMMIT_POOL_NAME;
pub(crate) use session::WritePool;
