//! The I/O shell: tailers reading the log, the node's wake-up session, and
//! document bodies.
//!
//! - `actor`: one dataset's tailer task around `DatasetCore`.
//! - `wake`: the node's `LISTEN` session, waking tailers.
//! - `bodies`: materializing bodies, with the node's document cache.
//! - `registry`: the node's tailers by dataset, halted ones for a while.

pub(crate) mod actor;
pub(crate) mod bodies;
pub(crate) mod registry;
pub(crate) mod wake;
