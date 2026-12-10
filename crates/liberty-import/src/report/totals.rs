//! [`ImportReport`]: everything one `liberty import` run did, typed (printed
//! by `print`). Lists are
//! [`Sampled`] (a total and the first few entries) so the report stays
//! bounded however large the archive is.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use liberty_core::{AclMode, AssetId, DatasetScope, DocumentId};
use liberty_store::{DatasetHandle, ImportJobId};

use crate::options::FailingAssets;

/// Entries a [`Sampled`] list keeps.
pub(crate) const SAMPLE: NonZeroUsize = NonZeroUsize::new(10).unwrap();

/// Distinct system-document id prefixes counted by name; the rest are
/// counted together (`skipped_other_prefixes`).
const MAX_SYSTEM_PREFIXES: usize = 64;

/// A count and its first [`SAMPLE`] entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sampled<T> {
    /// How many there were.
    pub total: u64,
    /// The first of them, in archive order.
    pub first: Vec<T>,
}

impl<T> Default for Sampled<T> {
    fn default() -> Self {
        Self {
            total: 0,
            first: Vec::new(),
        }
    }
}

impl<T> Sampled<T> {
    /// Counts `item`, keeping it while fewer than [`SAMPLE`] are kept. `O(1)`.
    pub(crate) fn push(&mut self, item: T) {
        self.total += 1;
        if self.first.len() < SAMPLE.get() {
            self.first.push(item);
        }
    }

    /// Retain a borrowed item only if there is still sample room.
    pub(crate) fn push_ref(&mut self, item: &T)
    where
        T: Clone,
    {
        self.add_counted(1, std::iter::once_with(|| item.clone()));
    }

    /// Counts `total` more, keeping the first of `items` while fewer than
    /// [`SAMPLE`] are kept. `O(SAMPLE)`.
    pub(crate) fn add_counted(&mut self, total: u64, items: impl IntoIterator<Item = T>) {
        self.total += total;
        let room = SAMPLE.get().saturating_sub(self.first.len());
        self.first.extend(items.into_iter().take(room));
    }
}

/// Whether the import did everything the archive asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportStatus {
    /// Done; the job is finished.
    Complete,
    /// Something listed in the report was not imported; the job stays open
    /// for `--resume`, and the command exits non-zero.
    Failed,
}

impl ImportStatus {
    /// Whether the import is complete.
    pub const fn is_success(self) -> bool {
        matches!(self, Self::Complete)
    }
}

/// Documents of `data.ndjson`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentTotals {
    /// Lines read (skipped system documents included).
    pub read: u64,
    /// Written by this run.
    pub written: u64,
    /// Content covered by earlier checkpoints, including earlier `--missing` skips.
    pub already_committed: u64,
    /// Left as they were by this run because their id exists (`--missing`).
    pub existing: Sampled<DocumentId>,
}

/// `_.`-prefixed documents (Q6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemDocumentTotals {
    /// Skipped documents per id prefix (`_.groups`).
    pub skipped: BTreeMap<String, u64>,
    /// Skipped documents whose prefix came after the first 64 prefixes.
    pub skipped_other_prefixes: u64,
    /// Release and variant definitions this version does not import yet.
    pub definitions_not_imported: Sampled<DocumentId>,
    /// Release definitions declaring a scheduled state, sampled independently.
    /// The archive check does not validate or apply the schedule.
    pub scheduled_releases: Sampled<DocumentId>,
    /// `system.group` documents (`_.groups.*`), never imported whatever
    /// `--allow-system-documents` says: Liberty projects them from its
    /// roles and memberships (`liberty role`, `liberty member`).
    pub projected: Sampled<DocumentId>,
}

impl SystemDocumentTotals {
    pub(crate) fn has_definitions(&self) -> bool {
        self.definitions_not_imported.total > 0
    }

    /// Counts one skipped document with id prefix `prefix`. `O(log 64)`.
    pub(crate) fn skip(&mut self, prefix: &str) {
        if let Some(count) = self.skipped.get_mut(prefix) {
            *count += 1;
        } else if self.skipped.len() < MAX_SYSTEM_PREFIXES {
            self.skipped.insert(prefix.to_owned(), 1);
        } else {
            self.skipped_other_prefixes += 1;
        }
    }
}

/// Reference clean-up (`REFERENCE_CLEANUP_RULES`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReferenceTotals {
    /// References given `_type: "reference"` or the target `_projectId`.
    pub cleaned: u64,
    /// Cross-dataset references removed (`--skip-cross-dataset-references`).
    pub cross_dataset_dropped: u64,
}

/// An asset imported under the id of its bytes (`--rehash-mismatched-assets`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RehashedAsset {
    /// The id the export names (and its documents referenced).
    pub expected: AssetId,
    /// The id of its bytes, which the references now name.
    pub computed: AssetId,
}

/// Why an asset was not imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetFailureReason {
    /// A document points at it but the archive holds no file for it (an
    /// asset `@sanity/export` could not download).
    Missing,
    /// Its bytes hash to another id (Q5).
    IdMismatch {
        /// The id of its bytes.
        computed: AssetId,
    },
    /// It is larger than an upload may be.
    TooLarge {
        /// The limit, in bytes.
        limit: u64,
    },
    /// Its bytes are not an asset the upload path takes (empty, not an
    /// image, undecodable header, SHA-1 collision).
    Unreadable {
        /// The upload path's reason.
        message: String,
    },
}

/// An asset that was not imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetFailure {
    /// The id the export names.
    pub asset: AssetId,
    /// Why.
    pub reason: AssetFailureReason,
}

/// Assets of `images/` and `files/`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetTotals {
    /// Asset documents created.
    pub created: u64,
    /// Assets the dataset held already (same bytes).
    pub existing: u64,
    /// Imported under the id of their bytes.
    pub rehashed: Sampled<RehashedAsset>,
    /// Not uploaded because only documents that already existed point at
    /// them (`--missing`, as `sanity dataset import`).
    pub not_referenced: u64,
    /// Not imported.
    pub failed: Sampled<AssetFailure>,
}

/// What one `liberty import` run did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    /// The job (resume it with `--resume`).
    pub job: ImportJobId,
    /// Where it imported to.
    pub dataset: DatasetScope,
    /// Access mode of the target dataset when the import began.
    pub acl_mode: AclMode,
    /// Whether everything was imported.
    pub status: ImportStatus,
    /// Documents.
    pub documents: DocumentTotals,
    /// `_.` documents.
    pub system_documents: SystemDocumentTotals,
    /// References.
    pub references: ReferenceTotals,
    /// Documents holding a literal CDN URL, kept as they are (Q7).
    pub literal_cdn_urls: Sampled<DocumentId>,
    /// Assets.
    pub assets: AssetTotals,
}

impl ImportReport {
    /// An empty report of `job` into `dataset`.
    pub(crate) fn new(job: ImportJobId, dataset: &DatasetHandle) -> Self {
        Self {
            job,
            dataset: dataset.scope.clone(),
            acl_mode: dataset.acl_mode,
            status: ImportStatus::Complete,
            documents: DocumentTotals::default(),
            system_documents: SystemDocumentTotals::default(),
            references: ReferenceTotals::default(),
            literal_cdn_urls: Sampled::default(),
            assets: AssetTotals::default(),
        }
    }

    /// Sets the status: failed when an asset failed and failing assets are
    /// not allowed, or when a definition was not imported.
    pub(crate) fn conclude(&mut self, failing: FailingAssets) {
        let assets_failed = self.assets.failed.total > 0 && failing == FailingAssets::Fail;
        let definitions = self.system_documents.has_definitions();
        self.status = if assets_failed || definitions {
            ImportStatus::Failed
        } else {
            ImportStatus::Complete
        };
    }
}

/// The archive path of `asset` (`files/<sha1>.pdf`).
pub(crate) fn archive_path(asset: &AssetId) -> String {
    format!(
        "{}/{}",
        asset.kind.family().cdn_segment(),
        asset.file_name()
    )
}
