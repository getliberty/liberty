//! The typed values of a chunked import: [`ImportJob`] with its
//! [`ImportJobId`] and [`Checkpoint`], and what one chunk did
//! ([`ChunkReport`], [`SkippedDocument`], [`DocumentNumber`]).

use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;

use liberty_core::{DocumentId, Sha256Hex, TransactionId};
use uuid::Uuid;

use super::error::ImportError;
use super::source::{SourceOffset, SourcePosition};
use crate::catalog::DatasetHandle;
use crate::seed::mode::ImportMode;

/// An import job's id (`import_jobs.job_id`): a `UUIDv7`, written as its
/// hyphenated text (what `--resume <job>` takes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImportJobId(Uuid);

impl ImportJobId {
    pub(crate) fn generate() -> Self {
        Self(Uuid::now_v7())
    }

    pub(crate) const fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for ImportJobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.hyphenated().fmt(f)
    }
}

impl FromStr for ImportJobId {
    type Err = uuid::Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

/// How far a job got: what its committed chunks hold, and where in the
/// input they end. Advanced in the transaction of each chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint {
    /// Chunks committed.
    pub chunks: u64,
    /// Documents read by those chunks (written or skipped).
    pub documents: u64,
    /// Input bytes they span.
    pub source_offset: SourceOffset,
    /// The SHA-256 of those bytes.
    pub prefix_sha256: Sha256Hex,
}

impl Checkpoint {
    /// Where a new job stands: nothing committed.
    pub(crate) fn start() -> Self {
        let at = SourcePosition::start();
        Self {
            chunks: 0,
            documents: 0,
            source_offset: at.offset,
            prefix_sha256: at.prefix_sha256,
        }
    }

    /// The input position after the committed chunks.
    pub fn position(&self) -> SourcePosition {
        SourcePosition {
            offset: self.source_offset,
            prefix_sha256: self.prefix_sha256,
        }
    }
}

/// A chunked, resumable import into one dataset in one mode
/// (`Store::import_job`, `Store::import_chunk`).
#[derive(Debug, Clone)]
pub struct ImportJob {
    /// The job's id (resume with it).
    pub id: ImportJobId,
    /// This run's refusal markers. Clones share them, a resume starts fresh.
    pub(crate) attempt: Uuid,
    /// The committed progress, as of this job's last chunk.
    pub checkpoint: Checkpoint,
    pub(crate) ds: DatasetHandle,
    pub(crate) mode: ImportMode,
    /// Input bytes per chunk (`ImportLimits::chunk_bytes`).
    pub(crate) chunk_bytes: u64,
    /// The transactions of the job's committed chunks: an id they wrote
    /// is a duplicate when the input names it again. `O(chunks)`.
    pub(crate) earlier: HashSet<String>,
    /// Whether the caller's input prefix up to `checkpoint.source_offset`
    /// has been verified against `checkpoint.prefix_sha256` (`true` for a
    /// fresh job at offset 0; `false` on resume until verified).
    pub(crate) prefix_verified: bool,
}

impl ImportJob {
    /// The dataset it imports into.
    pub fn dataset(&self) -> &DatasetHandle {
        &self.ds
    }

    /// What it does with an existing id.
    pub fn mode(&self) -> ImportMode {
        self.mode
    }

    /// Input bytes per chunk (`ImportLimits::chunk_bytes` by default).
    pub fn chunk_bytes(&self) -> u64 {
        self.chunk_bytes
    }

    /// Overrides the chunk byte budget (floored at 1 byte so every chunk
    /// makes progress).
    #[must_use]
    pub fn with_chunk_bytes(mut self, bytes: u64) -> Self {
        self.chunk_bytes = bytes.max(1);
        self
    }

    /// Verifies that the input being resumed matches the job's committed
    /// checkpoint at `at` (exact offset and SHA-256 prefix), allowing later
    /// chunks to commit. `O(1)`.
    pub fn verify_prefix(&mut self, at: SourcePosition) -> Result<(), ImportError> {
        if at.offset != self.checkpoint.source_offset {
            return Err(ImportError::OffsetMismatch {
                id: self.id,
                expected: self.checkpoint.source_offset,
                actual: at.offset,
            });
        }
        if at.prefix_sha256 != self.checkpoint.prefix_sha256 {
            return Err(ImportError::PrefixMismatch {
                id: self.id,
                offset: at.offset,
                expected: self.checkpoint.prefix_sha256,
                actual: at.prefix_sha256,
            });
        }
        self.prefix_verified = true;
        Ok(())
    }
}

/// The 1-based number of a document in an import's input (blank lines
/// not counted), as error messages and reports name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocumentNumber(u64);

impl DocumentNumber {
    /// Document number `n` (1-based).
    pub const fn new(n: u64) -> Self {
        Self(n)
    }

    /// The number.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The number of the document at 0-based input index `index`.
    pub(crate) fn of_index(index: usize) -> Self {
        Self(index as u64 + 1)
    }
}

impl fmt::Display for DocumentNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "document {} of the import", self.0)
    }
}

/// A document `createIfNotExists` left alone because its id exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedDocument {
    /// The existing id.
    pub id: DocumentId,
    /// Where the input named it.
    pub document: DocumentNumber,
}

/// What one `Store::import_chunk` (or `Store::import_next_chunk`) call did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkReport {
    /// One chunk committed with its checkpoint.
    Committed(CommittedChunk),
    /// The chunk ended at or before the job's resumed checkpoint and was
    /// skipped without touching the database.
    AlreadyCommitted {
        /// The job's committed checkpoint.
        checkpoint: Checkpoint,
    },
    /// The input holds nothing past the checkpoint: the import is done.
    Exhausted,
}

/// A committed chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedChunk {
    /// The transaction its documents were written in (every `_rev`);
    /// `None` when every document of the chunk was skipped.
    pub transaction: Option<TransactionId>,
    /// Documents written (created or replaced).
    pub written: usize,
    /// Documents skipped because their id exists (`createIfNotExists`).
    pub skipped: Vec<SkippedDocument>,
    /// Projected `_.groups.*` documents read and not written: the roles
    /// and memberships project them (`liberty role`, `liberty member`).
    pub projected: Vec<SkippedDocument>,
    /// The job's checkpoint after it.
    pub checkpoint: Checkpoint,
}
