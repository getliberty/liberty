//! The history reads over a real log, seeded through `Store::commit`:
//! transactions, document events and documents at a point. Human
//! review: access.
//!
//! - `actions`: events from a log the document actions wrote.
//! - `backfill`: migration 0070 over an existing log.
//! - `bounds`: bounded events paging (EB1), pagination parity, and `time=` probe (HB3).
//! - `transactions`: which transactions a read lists, in which order.
//! - `events`: events derived from committed mutations and release schedules.
//! - `documents`: documents at a revision or a time.
//! - `last_revision`: `HistoryPoint::LastRevision` for live, deleted, and unknown ids.
//! - `retention`: retention pruning (`createSquashed`), log consistency, and periodic snapshots.
//! - `review`: Studio's Review changes replay of effects.
//! - `schedule`: release schedule, unschedule, and scheduled-publish events.
//! - `squash`: pure `createSquashed` retention squashing.
//! - `support`: the lake and requests they share.

mod actions;
mod backfill;
mod bounds;
mod documents;
mod events;
mod last_revision;
mod retention;
mod review;
mod schedule;
mod squash;
mod support;
mod transactions;
