//! Tombstoned dataset background purge (human review: data
//! deletion, concurrency, and asset GC protocol).
//!
//! - `pass`: entry point (`Store::purge_deleted_datasets_once`), options,
//!   report, and tombstone claiming.
//! - `claims`: Phase 1 bounded `asset_claims` release honoring `gc_grace`.
//! - `rows`: Phase 2 `liberty_write.purge_dataset_rows` and Phase 3 final
//!   tombstone removal.

mod claims;
mod pass;
mod rows;

pub use pass::{DEFAULT_DATASET_PURGE_BATCH, DatasetPurgeOptions, PurgeReport};
