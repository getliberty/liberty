//! [`ImportOptions`]: what one `liberty import` run does, as typed policy
//! values. Each policy mirrors a `sanity dataset import` flag of the same
//! meaning, except
//! [`MismatchedAssets::Rehash`] (Q5) and `resume`.

use std::num::NonZeroUsize;

use liberty_core::{ImportLimits, Limits};
use liberty_store::{ImportJobId, ImportMode, ShapingFlags};

/// Who an import's transactions are recorded under (`txn_log.author`):
/// documents, asset documents and a dataset the import creates.
pub(crate) const IMPORT_AUTHOR: &str = "liberty-import";

/// What a failing asset does to the import (`--allow-failing-assets`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FailingAssets {
    /// The import fails (exit non-zero) and lists each failure (the CLI's default).
    #[default]
    Fail,
    /// The import succeeds; each failure is still listed.
    Allow,
}

/// What happens to `_.`-prefixed documents other than release and variant
/// definitions and `system.group`s (`--allow-system-documents`, Q6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SystemDocuments {
    /// Skipped and counted per id prefix (the CLI's default).
    #[default]
    Skip,
    /// Written as they are.
    Import,
}

/// What happens to references naming another dataset
/// (`--skip-cross-dataset-references`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CrossDatasetReferences {
    /// Kept, with `_projectId` set to the target project (the CLI's default).
    #[default]
    Keep,
    /// Removed from the document and counted.
    Skip,
}

/// What happens to an asset whose bytes do not hash to the id the export
/// names (Q5, `--rehash-mismatched-assets`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MismatchedAssets {
    /// Refused: a failure entry, nothing written for it.
    #[default]
    Refuse,
    /// Imported under the id of its bytes; the references to it are
    /// rewritten inside the same import. The first pass checks document
    /// transforms before uploading assets. The second writes documents.
    Rehash,
}

/// Optional count-only observer. Implementations must be nonblocking and
/// infallible. Calls describe this run, independent of the job checkpoint.
pub trait ImportProgress: std::fmt::Debug + Send + Sync {
    /// After a chunk commits, excluding skipped documents and any resumed prefix.
    fn committed(&self, writes: u64);

    /// One archive asset file reached a terminal outcome, including refusals.
    fn processed_asset(&self);
}

/// One import run's options. [`ImportOptions::new`] gives the CLI's
/// defaults for the flags; each field is one flag, except the CDN hosts the
/// caller names.
#[derive(Debug, Clone)]
pub struct ImportOptions {
    /// Observes committed chunks and completed asset files. Never affects resume identity.
    pub progress: Option<std::sync::Arc<dyn ImportProgress>>,
    /// What a document whose `_id` exists does (`--replace`, `--missing`).
    pub mode: ImportMode,
    /// The job to resume (`--resume <job>`), or `None` for a new one.
    pub resume: Option<ImportJobId>,
    /// `--allow-failing-assets`.
    pub failing_assets: FailingAssets,
    /// `--allow-system-documents`.
    pub system_documents: SystemDocuments,
    /// `--skip-cross-dataset-references`.
    pub cross_dataset_references: CrossDatasetReferences,
    /// `--rehash-mismatched-assets`.
    pub mismatched_assets: MismatchedAssets,
    /// Asset uploads in flight (`--asset-concurrency`).
    pub asset_concurrency: NonZeroUsize,
    /// Caps on the archive and the chunk size (`Limits::DEFAULT.import`).
    pub limits: ImportLimits,
    /// CDN hostnames counted, never rewritten, in strings (Q7); the binary
    /// passes `liberty_wire::hosts::SANITY_CDN_SUFFIXES` (this crate does
    /// not depend on the wire crate, so every caller names them).
    pub literal_cdn_hosts: &'static [&'static str],
}

/// An option that reshapes the documents a job writes. A job stores the
/// set it started with (`import_jobs.shaping`, by [`key`](Self::key)) and
/// a resume with another set is refused up front.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShapingOption {
    /// [`MismatchedAssets::Rehash`].
    RehashMismatchedAssets,
    /// [`CrossDatasetReferences::Skip`].
    SkipCrossDatasetReferences,
    /// [`SystemDocuments::Import`].
    AllowSystemDocuments,
}

impl ShapingOption {
    /// Every option, in declaration order.
    pub const ALL: [Self; 3] = [
        Self::RehashMismatchedAssets,
        Self::SkipCrossDatasetReferences,
        Self::AllowSystemDocuments,
    ];

    /// The option's name in `import_jobs.shaping`. Never changed once
    /// released (an open job's resume compares it), even when the flag is
    /// renamed; spelled as the flag was when first stored, which is how
    /// the store's `ShapingMismatch` names it.
    pub const fn key(self) -> &'static str {
        match self {
            Self::RehashMismatchedAssets => "--rehash-mismatched-assets",
            Self::SkipCrossDatasetReferences => "--skip-cross-dataset-references",
            Self::AllowSystemDocuments => "--allow-system-documents",
        }
    }

    /// The `liberty import` flag that turns it on, for messages. The
    /// server's test `every_shaping_option_is_an_import_flag` ties it to
    /// the flag clap derives.
    pub const fn flag(self) -> &'static str {
        match self {
            Self::RehashMismatchedAssets => "--rehash-mismatched-assets",
            Self::SkipCrossDatasetReferences => "--skip-cross-dataset-references",
            Self::AllowSystemDocuments => "--allow-system-documents",
        }
    }
}

impl ImportOptions {
    /// Whether these options turn `option` on.
    fn reshapes_with(&self, option: ShapingOption) -> bool {
        match option {
            ShapingOption::RehashMismatchedAssets => {
                self.mismatched_assets == MismatchedAssets::Rehash
            }
            ShapingOption::SkipCrossDatasetReferences => {
                self.cross_dataset_references == CrossDatasetReferences::Skip
            }
            ShapingOption::AllowSystemDocuments => self.system_documents == SystemDocuments::Import,
        }
    }

    /// The options among these that reshape the documents a job writes,
    /// as the job stores them.
    pub fn shaping(&self) -> ShapingFlags {
        ShapingFlags::new(
            ShapingOption::ALL
                .into_iter()
                .filter(|option| self.reshapes_with(*option))
                .map(ShapingOption::key),
        )
    }

    /// The CLI's defaults in `mode` with `asset_concurrency` uploads in
    /// flight (resolve `ImportLimits::asset_concurrency` for the host),
    /// counting URLs on `literal_cdn_hosts` (Q7).
    pub fn new(
        mode: ImportMode,
        asset_concurrency: NonZeroUsize,
        literal_cdn_hosts: &'static [&'static str],
    ) -> Self {
        Self {
            mode,
            progress: None,
            resume: None,
            failing_assets: FailingAssets::default(),
            system_documents: SystemDocuments::default(),
            cross_dataset_references: CrossDatasetReferences::default(),
            mismatched_assets: MismatchedAssets::default(),
            asset_concurrency,
            limits: Limits::DEFAULT.import,
            literal_cdn_hosts,
        }
    }
}
