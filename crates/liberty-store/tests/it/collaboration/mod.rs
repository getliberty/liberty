//! Store integration tests for organization collaboration stores
//! (`0080_collaboration_stores.sql`): negative `dataset_id` domain disjoint
//! from `live_datasets`, atomic `commit_collaboration` + `sequence` + `NOTIFY`,
//! `open_collaboration_source`, tombstone/purge/delete guards, and per-thread
//! concurrency serialization, and each answer of a thread write
//! (`thread_outcomes`).

mod concurrency;
mod store;
mod thread_outcomes;
