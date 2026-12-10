//! Streaming export archive reader (`tar.gz`, `.tar`, extracted directory, or
//! bare `.ndjson`), treating every byte as untrusted input.
//!
//! - `entry`: typed stream items (`ArchiveEntry`, `AssetBody`) and
//!   `ArchiveSink`; `assets.json` entries carry the store's `AssetFieldKey`
//!   and `liberty-assets`' `ExportedAssetFields`.
//! - `channel`: cancellable bounded SPSC queue eliminating drop-order deadlocks.
//! - `limits`: gzip-ratio guard, entry-size guard, and cancellation reader.
//! - `asset_map`: streaming `serde::de::Visitor` (`MapAccess`) over `assets.json`
//!   with per-entry byte and key-length caps and `\u0000` refusal.
//! - `directory`: `rustix` TOCTOU-free (`O_NOFOLLOW | O_NONBLOCK`) reader over
//!   an extracted export directory.
//! - `tar/`: `raw(true)` tar reader, capped PAX/GNU metadata, bounded NDJSON
//!   line reader, checksum-verified header sniffing, and logical path rules.
//! - `reader`: dedicated blocking reader thread over a bounded queue plus the
//!   shared synchronous streaming engine (`read_archive_sync`).

mod asset_map;
mod channel;
mod directory;
mod entry;
mod limits;
mod reader;
mod tar;

pub(crate) use entry::AssetSection;
pub use entry::{ArchiveEntry, ArchiveSink, AssetBody, parse_export_asset_file_name};
pub(crate) use reader::ASSET_BODY_BYTES;
pub use reader::{ArchiveReader, read_archive_sync};
