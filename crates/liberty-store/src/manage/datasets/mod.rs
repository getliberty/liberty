//! Datasets of the scope's projects: listing, creation (with its embeddings
//! settings), edits of the ACL mode and description, and deletion. A deleted dataset is a tombstone (`deleted_at`) until its purge
//! (task MD4); its name is free again at once. The data plane's
//! [`Catalog`](crate::Catalog) lists and creates through these statements
//! too (`*_in`, with the one project its caller authorized).
//! - `schemas`: workspace discovery and retrieval.

mod fork;
mod listing;
mod mirror;
mod row;
mod schemas;
mod writes;

pub use fork::{ForkDataset, ForkPoint, ForkedDataset};
pub use schemas::ManifestHeader;
pub use writes::{DatasetChange, NewDataset};
