//! Durable-read watermark for asynchronous sequencer commits (B11,
//! migration 0126): no log reader observes a stamp before its stamping
//! transaction's WAL commit record is flushed to disk, a crashed
//! sequencer's unpublished stamps are recovered by the sweeper, and a
//! stale row from a prior postmaster start never blocks readers.

mod readers;
mod recovery;
mod support;
