//! History retention pruning and `createSquashed` boundary compaction
//! (`public.dataset_history`, `public.history_retention`; M5 Task H2).
//!
//! # Modules
//!
//! - `batch`: converts raw log rows to [`super::HistoryTransaction`] and packs
//!   surviving [`super::SquashedDocument`]s into replacement boundary rows.
//! - `prune`: per-dataset retention pass under the dataset and sequencer
//!   advisory locks.
//! - `write`: atomic SQL deletes, boundary inserts, and watermark updates
//!   (human review: retention deletes).

mod batch;
mod prune;
mod write;

pub(super) use prune::prune_retention;
pub(crate) use prune::watermark;
