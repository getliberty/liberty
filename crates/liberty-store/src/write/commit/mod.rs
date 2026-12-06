//! `Store::commit`: read → plan → write → schedule (W4 brief §1), retried
//! from the read when a concurrent writer made the plan stale. Human
//! review: transactions and concurrency.
//!
//! Each attempt is one read statement and one `commit_txn` statement, both
//! autocommit: no transaction is open across a round trip. The one
//! exception is the last attempt of an actions request (`locked`), which
//! holds its family locks from before its read to its commit. Every written
//! document is guarded by its revision (or its absence) inside
//! `commit_txn`, so correctness never rests on the read's snapshot; a
//! guard that fails (`OL001`/`OL002`) sends the commit back to the read,
//! whose C2 lookup and fresh plan then give the client's answer.
//!
//! # Modules
//!
//! - `read`: the read step (`read.sql`).
//! - `call`: the `commit_txn` statement and the C2 lookup.
//! - `error_map`: what a failed `commit_txn` means for this loop.
//! - `writer`: [`Writer`], the loop, the write step and its failures.
//! - `prepare`: one attempt's read and plan, shared by both attempt kinds.
//! - `locked`: the last attempt of actions, which locks before it reads,
//!   and the guarded write of an attempt that carries schedule ops.
//! - `locked_tx`: the one locked commit transaction every pessimistic
//!   commit path (`locked`, release limits, comment threads) runs through.
//! - `attempt`: what each attempt plans from.
//! - `budget`: the bytes one attempt may read and write.
//! - `outcome`: what became of a commit whose connection failed.

mod attempt;
mod budget;
mod call;
mod error_map;
mod locked;
mod locked_tx;
mod outcome;
mod prepare;
mod read;
#[cfg(test)]
mod tests;
mod writer;

pub(crate) use budget::CommitBytes;
pub(crate) use locked_tx::{LockedWrite, OnLockTimeout, TxEnd, TxStep};
pub(crate) use outcome::Backend;
pub(crate) use read::{Member, Read, ReadSet, StoredRow, parse_rows, read};
pub(crate) use writer::{Landing, Writer};
