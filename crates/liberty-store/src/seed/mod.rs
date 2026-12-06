//! Bulk import: NDJSON reading (`ndjson`), CPU stages (`encode`: validation,
//! timestamps, bounded batches and binary `COPY` payloads), import modes
//! (`mode`), one chunk inside a transaction (`chunk`), chunked resumable jobs
//! (`job`), staged `assets.json` entries (`asset_fields`), the asset ids
//! its documents point at (`asset_refs`), the one-shot import (`import`),
//! and temporary offline snapshots (`shadow`).

mod asset_fields;
mod asset_refs;
mod chunk;
mod encode;
pub(crate) mod import;
mod job;
mod mode;
mod ndjson;
mod shadow;

pub use asset_fields::{AssetFieldKey, StagedAssetFields};
pub use asset_refs::{ImportDocument, MissingAssets};
pub use import::ImportReport;
pub use job::{
    Checkpoint, ChunkReport, CommittedChunk, DocumentNumber, ImportError, ImportJob, ImportJobId,
    ResumableSource, ShapingFlags, SkippedDocument, SourceOffset, SourcePosition,
};
pub use mode::ImportMode;
pub use ndjson::{NdjsonDocuments, NdjsonError, NdjsonErrorKind, read_ndjson};
pub use shadow::ShadowRehearsal;
