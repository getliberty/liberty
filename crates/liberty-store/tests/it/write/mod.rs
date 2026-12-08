//! The M2 write path against PostgreSQL: the `documents` layout and the
//! SQL functions of migrations 0007-0008. W4 adds the commit, sequencer
//! and log tests here.
//!
//! - `layout`: text bodies, the shadow, the body checks and scan.
//! - `upgrade`: the M2 block on a populated database, in both orders.
//! - `sql`: lock key spaces, dataset purge, log compression, the chain
//!   assertion.
//! - `race`: two sessions interleaved on the write path's locks.
//! - `guards`: what the commit and the sequencer refuse on their own.
//! - `hooks`: M5-F1 write hooks (`CommitBody::Release`, `CommitBody::Variant`).
//! - `variants`: M5-V2 content variant execution, batching, and family locks.
//! - `call`: calling `commit_txn` from a test.
//! - `locks`: the lock-class registry and the family lock order (Q4a).

mod authorship;
pub(crate) mod call;
mod guards;
mod hooks;
pub(crate) mod layout;
mod locks;
mod race;
mod sql;
mod upgrade;
mod variants;
