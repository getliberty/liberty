//! The crate's one error type.

use liberty_assets::AssetError;
use liberty_core::{AssetFamily, AssetIdError, ProjectId};
use liberty_store::{ImportJobId, StoreError};

use crate::options::ShapingOption;
use crate::target::TargetError;

/// Everything that can go wrong in `liberty-import`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Underlying I/O failure while reading an archive, directory or file.
    #[error("failed reading {context}: {source}")]
    Io {
        /// What the reader was accessing when the I/O error occurred.
        context: String,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// An archive entry carried a traversal, absolute, NUL or invalid UTF-8 name.
    #[error("unsafe archive entry name `{name}`: {reason}")]
    UnsafeEntryName {
        /// Displayable form of the rejected entry name.
        name: String,
        /// Why the name was refused.
        reason: String,
    },
    /// An archive or directory contained a symlink, hard link, device, FIFO or sparse entry.
    #[error(
        "unsupported entry `{name}` of type {kind}: only regular files and directories are allowed"
    )]
    UnsupportedEntryType {
        /// Logical name of the refused entry.
        name: String,
        /// Human-readable entry type.
        kind: String,
    },
    /// An archive entry (other than `data.ndjson`) exceeded `ImportLimits::max_entry_bytes`.
    #[error("archive entry `{name}` is {size} bytes, exceeding limit of {limit} bytes")]
    EntryTooLarge {
        /// Logical name of the entry.
        name: String,
        /// Declared or observed size in bytes.
        size: u64,
        /// Configured cap from `ImportLimits::max_entry_bytes`.
        limit: u64,
    },
    /// One line of `data.ndjson` exceeded `ImportLimits::max_document_bytes`.
    #[error("document at line {line} is {size} bytes, exceeding limit of {limit} bytes")]
    DocumentTooLarge {
        /// 1-based line number inside `data.ndjson`.
        line: u64,
        /// Observed byte count when the cap tripped.
        size: u64,
        /// Configured cap from `ImportLimits::max_document_bytes`.
        limit: u64,
    },
    /// A `data.ndjson` line contained a NUL byte (`U+0000`), which PostgreSQL text columns refuse.
    #[error("document at line {line} contains a NUL byte (U+0000)")]
    NulByteInDocument {
        /// 1-based line number inside `data.ndjson`.
        line: u64,
    },
    /// A `data.ndjson` line was not valid UTF-8.
    #[error("document at line {line} is not valid UTF-8: {source}")]
    InvalidUtf8InDocument {
        /// 1-based line number inside `data.ndjson`.
        line: u64,
        /// The UTF-8 validation failure.
        #[source]
        source: std::str::Utf8Error,
    },
    /// A gzip stream expanded past `ImportLimits::max_gzip_ratio` (gzip bomb defense).
    #[error(
        "gzip expansion ratio exceeded {max_ratio}x ({decompressed} decompressed bytes from {compressed} compressed bytes)"
    )]
    GzipRatioExceeded {
        /// Compressed bytes read so far.
        compressed: u64,
        /// Decompressed bytes emitted so far.
        decompressed: u64,
        /// Configured cap from `ImportLimits::max_gzip_ratio`.
        max_ratio: u32,
    },
    /// More than one `.ndjson` file was present in the archive or directory.
    #[error(
        "archive contains more than one .ndjson file (`{first}` and `{second}`); only one is supported"
    )]
    DuplicateNdjson {
        /// First `.ndjson` entry seen.
        first: String,
        /// Second `.ndjson` entry seen.
        second: String,
    },
    /// More than one `assets.json` file was present in the archive.
    #[error("archive contains more than one assets.json file (`{first}` and `{second}`)")]
    DuplicateAssetsMap {
        /// First `assets.json` entry seen.
        first: String,
        /// Second `assets.json` entry seen.
        second: String,
    },
    /// An archive or directory contained no `.ndjson` file.
    #[error("no .ndjson file found in export archive or directory")]
    MissingNdjson,
    /// `assets.json` was malformed or carried an invalid key or non-object value.
    #[error("invalid assets.json{}: {message}", entry.as_ref().map_or_else(String::new, |k| format!(" entry `{k}`")))]
    InvalidAssetsJson {
        /// Key being parsed when the error occurred, if known.
        entry: Option<String>,
        /// Description of the JSON or key error.
        message: String,
    },
    /// An entry under `images/` or `files/` did not name a valid `AssetId`.
    #[error("invalid {} asset file name `{name}`: {source}", family.prefix())]
    InvalidAssetFileName {
        /// The offending file name.
        name: String,
        /// Whether it came from `images/` or `files/`.
        family: AssetFamily,
        /// The underlying `AssetId` parse failure.
        #[source]
        source: AssetIdError,
    },
    /// A `_sanityAsset` pointer named a remote URL (`http://`, `https://`, …); Q8.
    #[error(
        "remote `_sanityAsset` pointer at `{path}` is not supported by `liberty import` (no outbound fetches); run `sanity dataset import` to fetch remote assets"
    )]
    RemoteAssetPointer {
        /// JSON path inside the document where the pointer occurred.
        path: String,
    },
    /// A `_sanityAsset` pointer was malformed or did not match a valid archive asset file name.
    #[error("invalid `_sanityAsset` pointer at `{path}`: {reason}")]
    InvalidAssetPointer {
        /// JSON path inside the document where the pointer occurred.
        path: String,
        /// Why the pointer was refused.
        reason: String,
    },
    /// A document nested deeper than `liberty_value::MAX_DEPTH`.
    #[error("document at `{path}` exceeds maximum nesting depth of {max_depth}")]
    MaxDepthExceeded {
        /// Maximum permitted container nesting depth.
        max_depth: usize,
        /// JSON path where the depth limit was exceeded.
        path: String,
    },
    /// An archive contained malformed or conflicting tar metadata
    /// or nonzero data after its end marker.
    #[error("malformed tar archive: {message}")]
    MalformedTar {
        /// Description of the tar format violation.
        message: String,
    },
    /// The dedicated archive reader thread panicked unexpectedly.
    #[error("archive reader thread terminated unexpectedly")]
    ReaderPanicked,
    /// A `data.ndjson` line is not JSON.
    #[error("document at line {line} is not valid JSON: {message}")]
    InvalidDocument {
        /// 1-based line number inside `data.ndjson`.
        line: u64,
        /// The parser's message.
        message: String,
    },
    /// A document could not be prepared for writing (pointer or depth).
    #[error("document `{id}` at line {line}: {source}")]
    Document {
        /// 1-based line number inside `data.ndjson`.
        line: u64,
        /// The document's `_id` (empty when it has none).
        id: String,
        /// What was wrong with it.
        #[source]
        source: Box<Error>,
    },
    /// An archive entry came after entries `@sanity/export` writes after it.
    #[error(
        "archive entry `{entry}` comes after {after}; an export holds `data.ndjson`, then \
         `assets.json`, then `files/` and `images/`"
    )]
    EntryOutOfOrder {
        /// The entry that came too late.
        entry: String,
        /// What had already been read.
        after: &'static str,
    },
    /// The archive holds an asset but the command has no blob storage.
    #[error(
        "the archive holds asset `{asset}` but no asset storage is configured: set \
         LIBERTY_BLOB_URL and LIBERTY_PUBLIC_CDN_URL as for `liberty serve`"
    )]
    AssetStorageMissing {
        /// The asset's archive path.
        asset: String,
    },
    /// The archive inventory could not be reconciled.
    #[error(transparent)]
    Inventory(#[from] crate::InventoryError),
    /// More assets than `ImportLimits::max_rehashed_assets` hash to another
    /// id than the export names.
    #[error(
        "more than {limit} assets of the archive hash to another id than the export names: \
         the archive is damaged beyond a repair import; export the dataset again"
    )]
    TooManyRehashedAssets {
        /// `ImportLimits::max_rehashed_assets`.
        limit: u32,
    },
    /// The target dataset cannot be imported into (its project, its access mode).
    #[error(transparent)]
    Target(#[from] TargetError),
    /// A kept cross-dataset reference names a dataset the target project
    /// lacks (`IMP/validateCdrDatasets.ts`).
    #[error(
        "a cross-dataset reference points at dataset \"{dataset}\", which does not exist in \
         project {project}: create it, then resume the job (below); or skip such references \
         with a new import, `{skip} --replace` (an option that reshapes documents cannot join \
         a started job; `--replace` rewrites what it committed)",
        skip = ShapingOption::SkipCrossDatasetReferences.flag()
    )]
    CrossDatasetTargetMissing {
        /// The missing dataset.
        dataset: String,
        /// The target project.
        project: ProjectId,
    },
    /// A resume passes other options that reshape documents than its job
    /// started with (`ImportError::ShapingMismatch`), refused before any
    /// input is read.
    #[error(
        "{source}\nnext: run the same command with the job's options, or start a new import \
         with these options and `--replace` (it rewrites the documents the job committed)"
    )]
    ResumeOptionsDiffer {
        /// The store's refusal, naming both sets of options.
        #[source]
        source: StoreError,
    },
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The upload path refused an asset as busy. The asset stage keeps
    /// within the upload memory and the compute pool's slots
    /// (`UploadCapacity`), so this is left only for a blob the store is
    /// deleting past the claim's wait, or a shutdown; the archive body is
    /// a one-pass stream, so the upload cannot be retried in place.
    #[error(
        "asset `{asset}` was refused as busy (its blob is being deleted, or the process is \
         shutting down): resume the job (below) to upload it again"
    )]
    UploadBusy {
        /// The asset's archive path.
        asset: String,
    },
    /// An asset upload failed for a reason other than its content (blob store, catalog).
    #[error("asset `{asset}` upload failed: {source}")]
    Asset {
        /// The asset's archive path.
        asset: String,
        /// What the upload path reported (boxed: keeps `Error` small).
        #[source]
        source: Box<AssetError>,
    },
    /// The byte budget between stages was closed, which nothing does (a bug).
    #[error("the import's byte budget was closed while a stage waited for room")]
    BudgetClosed(#[source] tokio::sync::AcquireError),
    /// A store writer (documents, `assets.json` rows) stopped taking
    /// entries before the archive's entries for it ended.
    #[error("the {stage} writer stopped before the archive's {stage} ended")]
    WriterStopped {
        /// `documents` or `assets.json`.
        stage: &'static str,
    },
    /// An import job stopped after it was opened; its committed chunks stay.
    #[error(
        "import job {job} stopped: {source}\nnext: fix the cause, then run the same command \
         with `--resume {job}`"
    )]
    Interrupted {
        /// The job to resume.
        job: ImportJobId,
        /// Why it stopped.
        #[source]
        source: Box<Error>,
    },
}

/// `Result` with this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
