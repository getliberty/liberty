//! Organization-scoped collaboration stores for Comments v2
//! (`public.collaboration_stores`, migration `0080_collaboration_stores.sql`;
//! decision `2026-12-11-comments-v2-collaboration-store`).
//!
//! Each organization gets a negative `dataset_id` (`<= -1`), disjoint from
//! `public.datasets` (`>= 1`). [`CollaborationStoreHandle`] is a dedicated
//! newtype so callers cannot confuse content datasets and collaboration stores.

mod catalog;
mod handle;
mod source;
mod thread_tx;

pub use catalog::{CollaborationStores, StoredCommentRow};
pub use handle::CollaborationStoreHandle;
pub use thread_tx::{LockedThreadSnapshot, ThreadCommitError, ThreadCommitOutcome, ThreadPlan};
