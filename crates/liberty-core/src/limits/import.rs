//! [`ImportLimits`]: what one import of a `sanity dataset export` archive
//! may hold and spend (`liberty-import`, the store's bulk writer). The
//! archive is untrusted input; every cap turns a hostile archive into a
//! typed refusal.

use std::num::NonZeroU32;

use super::Parallelism;

/// Bounds of one import. Sizes in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImportLimits {
    /// Input bytes of documents committed in one transaction (one chunk,
    /// one checkpoint). The chunk's effects go into one `txn_log` row, and
    /// PostgreSQL caps one field at 1 GiB: 64 MiB leaves room for effects
    /// several times the input (escaping, the per-document entries) while
    /// keeping a chunk's memory and a resume's lost work small.
    pub chunk_bytes: u64,
    /// Longest `data.ndjson` line (one document). Every document an export
    /// holds was written through a hosted mutation (4 MB per mutation).
    /// Eightfold headroom gives 32 MiB,
    /// half a chunk, so one document always fits a chunk.
    pub max_document_bytes: u64,
    /// Largest archive entry other than `data.ndjson` (an asset file or
    /// `assets.json`), from its header before a byte of it is read, so a
    /// sparse or lying 10 GiB entry is refused at once. Above the largest
    /// file upload (`assets.max_file_upload_bytes`), which still bounds
    /// each asset at upload, so no importable asset is refused here.
    pub max_entry_bytes: u64,
    /// Bytes of documents or `assets.json` entries in flight between two
    /// stages of the import (the archive reader and the document stage,
    /// the document stage and the chunk writer, the archive and the
    /// `assets.json` staging): each hand-off waits for room instead of
    /// queueing a count of entries that could each be `max_document_bytes`.
    /// One larger entry is admitted alone. 16 MiB keeps every stage busy
    /// (a writer batch is 1 MiB) at a fraction of the process budget.
    pub pipeline_bytes: u64,
    /// Most decompressed bytes per compressed byte read so far. A gzip
    /// bomb expands at deflate's ceiling, about 1032×; real exports stay
    /// far below it (JSON 5–20×, even repetitive synthetic NDJSON a few
    /// hundred×, asset bytes about 1×). 500× admits them and refuses a
    /// bomb.
    pub max_gzip_ratio: u32,
    /// Asset uploads in flight. Each hashes its bytes and writes them to
    /// the blob store: two per core keeps the CPU busy while the other
    /// waits on the store. Provisional until the M6-P1 baseline; the CLI's
    /// `--asset-concurrency` overrides it as a fixed count.
    pub asset_concurrency: Parallelism,
    /// Release and variant definitions (`_.releases.*`, `_.variants.*`)
    /// held until the content is committed, since they are imported last
    /// through the release and variant planners. A definition is a small
    /// metadata document; the count bounds that buffer.
    pub max_system_documents: u32,
    /// Assets imported under the id of their bytes in one import
    /// (`--rehash-mismatched-assets`): the documents pass, which runs after
    /// the uploads, holds each export id → new id pair to rewrite the
    /// references (about 200 bytes each). Mismatched bytes are a repair
    /// case (an SVG sanitised after export, a corrupted file), a handful
    /// per dataset; an archive past the cap is refused, typed, before any
    /// document is written.
    pub max_rehashed_assets: u32,
    /// Asset ids held to choose uploads by when only referenced assets are
    /// imported (`--missing`), about 100 bytes each. Not a refusal: a job
    /// whose documents point at more is asked per asset file instead.
    pub max_held_references: u32,
}

impl ImportLimits {
    /// The defaults (`Limits::DEFAULT.import`).
    pub const DEFAULT: Self = Self {
        chunk_bytes: 64 << 20,
        max_document_bytes: 32 << 20,
        max_entry_bytes: 4 << 30,
        pipeline_bytes: 16 << 20,
        max_gzip_ratio: 500,
        asset_concurrency: Parallelism::PerCore(NonZeroU32::MIN.saturating_add(1)),
        max_system_documents: 10_000,
        max_rehashed_assets: 10_000,
        max_held_references: 10_000,
    };
}
