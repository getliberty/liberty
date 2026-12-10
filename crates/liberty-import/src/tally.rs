//! [`Tally`]: what the stages of one run counted, folded into the
//! [`ImportReport`] at the end. Bounded: the report's lists are
//! [`Sampled`](crate::Sampled); which assets documents point at lives in
//! the store (`public.import_asset_refs`), not here; the rehash map holds
//! at most `ImportLimits::max_rehashed_assets` pairs.

use std::collections::{HashMap, hash_map::Entry};

use liberty_core::{AssetId, DocumentId};
use liberty_store::{DatasetHandle, ImportJobId, MissingAssets};

use crate::asset::Uploaded;
use crate::document::TransformReport;
use crate::options::FailingAssets;
use crate::report::{AssetFailure, AssetFailureReason, ImportReport, RehashedAsset};
use crate::{Error, InventoryError, Result};

/// The counts of one run.
#[derive(Debug)]
pub(crate) struct Tally {
    pub(crate) report: ImportReport,
    /// Export id → id of the bytes, for `--rehash-mismatched-assets`.
    pub(crate) rehashed: HashMap<AssetId, AssetId>,
    /// The most pairs `rehashed` may hold.
    max_rehashed: u32,
}

impl Tally {
    pub(crate) fn new(job: ImportJobId, dataset: &DatasetHandle, max_rehashed: u32) -> Self {
        Self {
            report: ImportReport::new(job, dataset),
            rehashed: HashMap::new(),
            max_rehashed,
        }
    }

    /// Counts content document `id` as the transform summarised it. `O(1)`.
    pub(crate) fn document(&mut self, id: &DocumentId, summary: &TransformReport) {
        let refs = &mut self.report.references;
        refs.cleaned += summary.cleaned_references as u64;
        refs.cross_dataset_dropped += summary.dropped_cross_dataset_references as u64;
        if summary.has_literal_cdn_urls() {
            self.report.literal_cdn_urls.push(id.clone());
        }
    }

    /// Counts one upload of the asset the export names `id`; refused past
    /// `max_rehashed_assets` rehashed assets.
    pub(crate) fn uploaded(&mut self, id: AssetId, outcome: Uploaded) -> Result<()> {
        let computed = match outcome {
            Uploaded::Created(computed) => {
                self.report.assets.created += 1;
                computed
            }
            Uploaded::Existing(computed) => {
                self.report.assets.existing += 1;
                computed
            }
            Uploaded::Failed(reason) => {
                let failure = AssetFailure { asset: id, reason };
                self.report.assets.failed.push(failure);
                return Ok(());
            }
            Uploaded::NotReferenced => {
                self.report.assets.not_referenced += 1;
                return Ok(());
            }
        };
        if computed == id {
            return Ok(());
        }
        // Uploads finish out of order. Never let their completion order
        // choose which of two different replacements a document receives.
        let count = self.rehashed.len();
        let entry = self.rehashed.entry(id);
        if let Entry::Occupied(previous) = &entry
            && previous.get() != &computed
        {
            return Err(InventoryError::DuplicateFile {
                id: previous.key().clone(),
            }
            .into());
        }
        if count >= self.max_rehashed as usize {
            return Err(Error::TooManyRehashedAssets {
                limit: self.max_rehashed,
            });
        }
        self.report.assets.rehashed.push(RehashedAsset {
            expected: entry.key().clone(),
            computed: entry.or_insert(computed).clone(),
        });
        Ok(())
    }

    /// The report: the assets documents point at that the dataset lacks
    /// added as failures, the status set.
    pub(crate) fn finish(mut self, missing: MissingAssets, failing: FailingAssets) -> ImportReport {
        let failed = &mut self.report.assets.failed;
        failed.add_counted(
            missing.total,
            missing.first.into_iter().map(|asset| AssetFailure {
                asset,
                reason: AssetFailureReason::Missing,
            }),
        );
        self.report.conclude(failing);
        self.report
    }
}
