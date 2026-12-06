//! Typed errors of a chunked, resumable bulk import (`Store::import_job`,
//! `Store::import_chunk`, `Store::stage_asset_fields`).

use liberty_core::{DocumentId, Sha256Hex};

use super::checkpoint::{DocumentNumber, ImportJobId};
use super::shaping::ShapingFlags;
use super::source::SourceOffset;
use crate::seed::asset_fields::AssetFieldKey;
use crate::seed::mode::ImportMode;

/// Why a chunked bulk import failed (typed outcomes; never silent).
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// [`ImportMode::Create`] met a document whose `_id` already exists in the
    /// dataset.
    #[error("document \"{id}\" ({document}) already exists in the dataset")]
    IdExists {
        /// The existing document's `_id`.
        id: DocumentId,
        /// Where the input named it.
        document: DocumentNumber,
    },
    /// No import job with `id` exists in the target dataset.
    #[error("import job {id} was not found for this dataset")]
    JobNotFound {
        /// The requested job id.
        id: ImportJobId,
    },
    /// Resuming a job was asked with a different [`ImportMode`] than the job
    /// started with.
    #[error("import job {id} uses mode {expected}, not {actual}")]
    ModeMismatch {
        /// The job id.
        id: ImportJobId,
        /// Mode stored on the job row.
        expected: ImportMode,
        /// Mode passed to resume.
        actual: ImportMode,
    },
    /// Resuming a job was asked with other options that reshape documents
    /// than the job started with: its committed documents were written
    /// with the job's.
    #[error(
        "import job {id} was started with {started}, but this run passes {resumed}: options \
         that reshape documents cannot change within a job"
    )]
    ShapingMismatch {
        /// The job id.
        id: ImportJobId,
        /// The options stored on the job row.
        started: ShapingFlags,
        /// The options passed to resume.
        resumed: ShapingFlags,
    },
    /// The job already completed (`finished_at` is set) and cannot accept more
    /// chunks.
    #[error("import job {id} is already finished")]
    JobFinished {
        /// The finished job id.
        id: ImportJobId,
    },
    /// The resumed input's SHA-256 at the committed `offset` differs from the
    /// checkpoint (different input or modified prefix).
    #[error(
        "import job {id}: input prefix at {offset} does not match checkpoint \
         (expected {expected}, got {actual})"
    )]
    PrefixMismatch {
        /// The job id.
        id: ImportJobId,
        /// Committed byte offset.
        offset: SourceOffset,
        /// Prefix digest stored on the job row.
        expected: Sha256Hex,
        /// Prefix digest supplied by the caller.
        actual: Sha256Hex,
    },
    /// A chunk's source offset moved backwards or jumped past an unverified
    /// checkpoint boundary.
    #[error("import job {id}: source offset {actual} does not match checkpoint offset {expected}")]
    OffsetMismatch {
        /// The job id.
        id: ImportJobId,
        /// Checkpoint byte offset.
        expected: SourceOffset,
        /// Supplied byte offset.
        actual: SourceOffset,
    },
    /// Another writer advanced the job's checkpoint concurrently.
    #[error(
        "import job {id}: checkpoint changed concurrently (expected {expected_chunks} chunks, \
         database has {actual_chunks})"
    )]
    ConcurrentJobUpdate {
        /// The job id.
        id: ImportJobId,
        /// Chunks the handle expected.
        expected_chunks: u64,
        /// Chunks stored in PostgreSQL.
        actual_chunks: u64,
    },
    /// A single `import_chunk` call supplied more input bytes than the job's
    /// chunk budget (more than one document past the cap).
    #[error("chunk size {bytes} bytes exceeds job chunk limit {limit} bytes")]
    ChunkTooLarge {
        /// Input bytes read before hitting the limit.
        bytes: u64,
        /// The job's byte cap (`ImportLimits::chunk_bytes`).
        limit: u64,
    },
    /// An `assets.json` key was not `<image|file>-<40 lowercase hex>`.
    #[error("invalid asset field key {input:?}: {reason}")]
    InvalidAssetFieldKey {
        /// The malformed key.
        input: String,
        /// Why it failed to parse.
        reason: String,
    },
    /// `assets.json` contained the same `<family>-<sha1>` key more than once.
    #[error("duplicate asset field key {}", key.map_or_else(|| "(cross-batch)".to_owned(), |k| k.to_string()))]
    DuplicateAssetField {
        /// The duplicate key when detected within a batch (`None` on a
        /// cross-batch PostgreSQL primary-key conflict).
        key: Option<AssetFieldKey>,
    },
    /// A staged `assets.json` entry's JSON body exceeded
    /// `ImportLimits::max_document_bytes`.
    #[error("asset fields for {key} are {bytes} bytes (limit {limit} bytes)")]
    AssetFieldsTooLarge {
        /// The entry's `<family>-<sha1>` key.
        key: AssetFieldKey,
        /// Actual byte length.
        bytes: usize,
        /// Configured byte cap (`ImportLimits::max_document_bytes`).
        limit: u64,
    },
    /// The caller stopped feeding an import's input before its end (its
    /// own error is the cause); what was read is rolled back.
    #[error("the {input} input of the import stopped before its end")]
    InputAborted {
        /// Which input (`data.ndjson`, `assets.json`).
        input: &'static str,
    },
}
