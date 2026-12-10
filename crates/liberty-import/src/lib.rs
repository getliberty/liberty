//! `liberty import`: moves a `sanity dataset export` archive into a dataset
//! as a stream, keeping every document id, timestamp, reference and asset
//! id.
//!
//! # Architecture
//! A pipeline of bounded stages over the services that already exist; it
//! adds no writer and no upload path of its own. Modules (structure §5 row
//! "an export archive reader or import stage"):
//! - `archive/` (M6-F1): the reader. `tar` entries over gzip-ratio-capped
//!   `flate2` on one blocking thread, typed entries into a bounded channel;
//!   caps from [`ImportLimits`](liberty_core::ImportLimits).
//! - `document/` (M6-F1, M6-I1): `_sanityAsset` pointers back to asset
//!   references, the CLI's reference clean-up rules (one table), Q7 literal
//!   CDN URL counting and Q8 remote pointer refusal, feeding the store's
//!   chunked bulk writer (`liberty-store/src/seed/`).
//! - `asset/` (M6-I1): `assets.json` staged into the job's rows, asset
//!   bodies through `liberty-assets`' `UploadService` with the id the
//!   export names, `asset_concurrency` in flight; which assets the written
//!   documents reference is the store's (`public.import_asset_refs`).
//! - `system/` (M6-I2, planned): `_.releases.*` and `_.variants.*` through
//!   the `liberty-mutate` release and variant planners. Until then they are
//!   listed as not imported and the report fails.
//! - `pipeline.rs` (M6-I1): [`import_archive`], the stages in archive order
//!   (two reads with `--rehash-mismatched-assets`), and [`check_archive`] for offline inspection.
//! - `options.rs`: [`ImportOptions`] and its typed policies, one per CLI flag.
//! - `report/` (M6-I1): the typed [`ImportReport`] and how it prints.
//! - `tally.rs`: what the stages count, folded into the report.
//! - `budget.rs`: the byte budget between stages and for uploads in flight
//!   (`ImportLimits::pipeline_bytes`, `upload_memory_bytes`).
//! - `shadow/`: offline listener replay and import snapshot comparison in private storage.
//! - `resume.rs`: opening or resuming the store's import job.
//! - `target.rs`: [`prepare_dataset`], the target dataset (Q9) and the
//!   access mode of one it creates ([`TargetAcl`]: private by default).
//!
//! It deliberately does not fetch remote URLs, extract to disk or serve
//! HTTP: the `liberty` binary (`liberty-server/src/cli/import.rs`) wires it.
//!
//! ## Invariants
//! - The archive is untrusted: no entry is extracted to disk, entry names
//!   never become paths, symlinks, hard links and devices are refused, and
//!   entry sizes and the gzip expansion ratio are capped.
//! - Memory is bounded independent of the dataset: no stage holds it, and
//!   every channel between stages is bounded by count and by bytes; a full
//!   budget makes a stage wait, never fail.
//! - Every skipped document, skipped asset and id mismatch is a typed entry
//!   of the report; nothing is dropped silently.
//! - Documents are written only by `liberty-store`'s seed writer, assets
//!   only by `UploadService`; none of their logic is copied here.
//! - An import publishes nothing it was not told to: a dataset it creates
//!   is private unless `--acl-mode` says otherwise, and an existing
//!   dataset's access mode is never changed (a differing `--acl-mode` is
//!   refused before any write).
//! - Exactly once: each chunk's documents, log rows and checkpoint commit
//!   in one store transaction; a resume re-reads the archive, the store
//!   skips the committed prefix after checking its hash, and uploads are
//!   idempotent (`Created::Existing`).
//!
//! ## API boundary
//! Public: offline rehearsal ([`compare_import`], [`rehearse_shadow`], [`ShadowReport`], [`ShadowError`], [`VerifiedTransition`], [`validate_full_dataset_mutation`], [`TransactionGroupAccumulator`], [`CompletedTransactionGroup`]), the import's upload memory (`upload_limits`,
//! `asset_stage_worst_case_bytes`), the archive reader (`ArchiveEntry`, `ArchiveReader`,
//! `ArchiveSink`, `AssetBody`, `parse_export_asset_file_name`,
//! `read_archive_sync`), the document transform (`transform_document`,
//! `TransformOptions`, `TransformReport`, `REFERENCE_CLEANUP_RULES`,
//! `ReferenceRule`, `ReferenceRuleKind`, `SYSTEM_DOCUMENT_RULES`,
//! `SystemDocumentRule`, `SystemRoute`), the pipeline (`import_archive`, `check_archive`,
//! `check_archive_with_inventory`, `InventorySources`,
//! `prepare_dataset`, `TargetAcl`, `TargetDataset`, `TargetError`, `ImportOptions`, `ImportProgress`, `FailingAssets`,
//! `SystemDocuments`, `CrossDatasetReferences`, `MismatchedAssets`, `ShapingOption`), the
//! report (`ArchiveCheck`, `AssetComparison`, `DocumentComparison`, `InventoryError`, `ArchiveLocation`,
//! `ImportReport`, `ImportStatus`, `DocumentTotals`,
//! `SystemDocumentTotals`, `ReferenceTotals`, `AssetTotals`, `AssetFailure`,
//! `AssetFailureReason`, `RehashedAsset`, `Sampled`), `Error` and `Result`.
//! Everything else is `pub(crate)`. Consumers: `server`
//! (`cli/import.rs`), `liberty-fuzz`.
//!
//! ## Testing
//! Narrowest loop: `cargo nextest run -p liberty-import -E 'test(<name>)'`.
//! Fuzz: `fuzz/import_archive`.

#![warn(missing_docs)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod archive;
mod asset;
mod budget;
mod document;
mod error;
mod options;
mod pipeline;
mod report;
mod resume;
mod shadow;
mod tally;
mod target;

pub use archive::{
    ArchiveEntry, ArchiveReader, ArchiveSink, AssetBody, parse_export_asset_file_name,
    read_archive_sync,
};
pub use asset::{asset_stage_worst_case_bytes, upload_limits};
pub use document::{
    REFERENCE_CLEANUP_RULES, ReferenceRule, ReferenceRuleKind, SYSTEM_DOCUMENT_RULES,
    SystemDocumentRule, SystemRoute, TransformOptions, TransformReport, transform_document,
};
pub use error::{Error, Result};
pub use options::{
    CrossDatasetReferences, FailingAssets, ImportOptions, ImportProgress, MismatchedAssets,
    ShapingOption, SystemDocuments,
};
pub use pipeline::{
    InventoryError, InventorySources, check_archive, check_archive_with_inventory, import_archive,
};
pub use report::{
    ArchiveCheck, ArchiveLocation, AssetComparison, AssetFailure, AssetFailureReason, AssetTotals,
    DocumentComparison, DocumentTotals, ImportReport, ImportStatus, ReferenceTotals, RehashedAsset,
    Sampled, SystemDocumentTotals,
};
pub use shadow::{
    CompletedTransactionGroup, ShadowError, ShadowReport, TransactionGroupAccumulator,
    VerifiedTransition, compare_import, rehearse_shadow, validate_full_dataset_mutation,
};
pub use target::{TargetAcl, TargetDataset, TargetError, prepare_dataset};
