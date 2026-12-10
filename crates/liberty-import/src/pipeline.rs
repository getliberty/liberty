//! [`import_archive`]: one import run, in archive order (`@sanity/export`
//! writes `data.ndjson`, then `assets.json`, then `files/`, then `images/`).
//!
//! Both paths require the tar document header before staging asset fields
//! or uploading files. An empty `data.ndjson` is valid. The header order
//! arrives with the entries, so no additional archive scan is needed.
//!
//! One pass by default: documents → the store's chunked writer;
//! `assets.json` → the job's staged rows; asset files → the upload path;
//! then the report. Documents land before their asset documents, as with
//! the CLI; the bulk writer checks no reference, so the order is safe, and
//! an asset is served once its upload commits.
//!
//! With `--rehash-mismatched-assets` (Q5) the first pass validates document
//! transforms before uploading assets. The second pass writes documents
//! once, rewriting references to the ids of the uploaded bytes.
//!
//! The asset ids the written documents point at are recorded by the store
//! with each chunk (`public.import_asset_refs`); after the uploads one
//! query lists those the dataset still lacks (missing from the archive).
//!
//! Every error after the job is open is [`Error::Interrupted`], naming the
//! job to resume. A failed report leaves the job open; a complete one
//! finishes it.
//! - `check`: offline validation of documents and asset files.

use std::collections::{HashMap, HashSet};

use liberty_assets::{AssetCatalog, AssetDocuments, BlobStore, UploadService};
use liberty_core::AssetId;
use liberty_store::{DatasetHandle, ImportJob, ImportMode, Store};

use crate::archive::{ArchiveEntry, ArchiveReader};
use crate::asset::{AssetSelection, AssetStage, stage_fields, upload_assets};
use crate::budget::ByteBudget;
use crate::document::{DocumentStage, write_documents};
use crate::options::{ImportOptions, MismatchedAssets};
use crate::report::{ImportReport, SAMPLE, SystemDocumentTotals};
use crate::resume::open_job;
use crate::tally::Tally;
use crate::{Error, Result};

mod check;
pub use check::{InventoryError, InventorySources, check_archive, check_archive_with_inventory};

/// Imports the archive `open` reads into `ds` through `store` (documents)
/// and `uploads` (assets; `None` when no blob storage is configured, which
/// fails the first asset). `open` is called once, or twice with
/// [`MismatchedAssets::Rehash`].
///
/// Complexity: `O(archive bytes)` time; memory independent of the archive
/// (bounded channels, chunked writes, sampled report, asset references in
/// the store, at most `ImportLimits::max_rehashed_assets` rehashed ids).
pub async fn import_archive<B, C, D, O>(
    store: &Store,
    uploads: Option<&UploadService<B, C, D>>,
    ds: &DatasetHandle,
    open: O,
    options: &ImportOptions,
) -> Result<ImportReport>
where
    B: BlobStore,
    C: AssetCatalog,
    D: AssetDocuments,
    O: Fn() -> Result<ArchiveReader>,
{
    // Open the archive first: a wrong path leaves no job behind.
    let reader = open()?;
    let mut job = open_job(store, ds, options).await?;
    let interrupted = |job: &ImportJob, source: Error| Error::Interrupted {
        job: job.id,
        source: Box::new(source),
    };
    let mut tally = Tally::new(job.id, ds, options.limits.max_rehashed_assets);
    let assets = AssetStage {
        store,
        uploads,
        ds,
        options,
        selection: selection(options),
    };
    // One byte budget for the documents and `assets.json` in flight (the
    // stages run one after the other).
    let budget = ByteBudget::new(options.limits.pipeline_bytes);
    let run = Run {
        assets: &assets,
        budget: &budget,
    };
    let ran = match options.mismatched_assets {
        MismatchedAssets::Refuse => one_pass(&run, &mut job, reader, &mut tally).await,
        MismatchedAssets::Rehash => two_passes(&run, &mut job, reader, &open, &mut tally).await,
    };
    ran.map_err(|source| interrupted(&job, source))?;
    let missing = store
        .missing_import_assets(&job, SAMPLE)
        .await
        .map_err(|source| interrupted(&job, source.into()))?;
    let report = tally.finish(missing, options.failing_assets);
    if report.status.is_success() {
        store
            .finish_import_job(&job)
            .await
            .map_err(|source| interrupted(&job, source.into()))?;
    }
    Ok(report)
}

/// Which asset files the run uploads: under `--missing` only those a
/// written document points at, which a one-pass run knows by then.
fn selection(options: &ImportOptions) -> AssetSelection {
    match (options.mode, options.mismatched_assets) {
        (ImportMode::CreateIfNotExists, MismatchedAssets::Refuse) => AssetSelection::Referenced,
        _ => AssetSelection::All,
    }
}

/// What the stages of one run share.
struct Run<'a, B, C, D> {
    assets: &'a AssetStage<'a, B, C, D>,
    /// `ImportLimits::pipeline_bytes` of documents or `assets.json`
    /// entries in flight.
    budget: &'a ByteBudget,
}

/// Documents, `assets.json`, then the asset files, in one read.
async fn one_pass<B, C, D>(
    run: &Run<'_, B, C, D>,
    job: &mut ImportJob,
    mut reader: ArchiveReader,
    tally: &mut Tally,
) -> Result<()>
where
    B: BlobStore,
    C: AssetCatalog,
    D: AssetDocuments,
{
    let assets = run.assets;
    let stage = document_stage(assets, None).await?;
    let next = write_documents(assets.store, job, &mut reader, (&stage, run.budget), tally).await?;
    write_assets(run, job, next, reader, tally).await
}

/// Stage the current archive's map before any upload, in either pass order.
/// A nonempty map replaces the job's staged rows atomically. An empty or
/// omitted map emits no entries, so a resumed upload must clear old rows
/// explicitly. A retry after interruption repeats that same replacement.
async fn write_assets<B: BlobStore, C: AssetCatalog, D: AssetDocuments>(
    run: &Run<'_, B, C, D>,
    job: &ImportJob,
    next: Option<ArchiveEntry>,
    mut reader: ArchiveReader,
    tally: &mut Tally,
) -> Result<()> {
    let assets = run.assets;
    let first = match next {
        Some(ArchiveEntry::AssetFields { key, fields }) => {
            stage_fields(assets.store, job, (key, fields), &mut reader, run.budget).await?
        }
        Some(file @ ArchiveEntry::Asset { .. }) if assets.options.resume.is_some() => {
            assets.store.clear_asset_fields(job).await?;
            Some(file)
        }
        other => other,
    };
    match first {
        Some(entry) => upload_assets(assets, job, entry, reader, tally).await,
        None => Ok(()),
    }
}

/// Run document checks before uploading, then recheck with fresh dataset
/// names and the completed rehash map. Store-only errors and source changes
/// between passes can still interrupt the job after uploads commit.
async fn two_passes<B, C, D, O>(
    run: &Run<'_, B, C, D>,
    job: &mut ImportJob,
    mut reader: ArchiveReader,
    open: &O,
    tally: &mut Tally,
) -> Result<()>
where
    B: BlobStore,
    C: AssetCatalog,
    D: AssetDocuments,
    O: Fn() -> Result<ArchiveReader>,
{
    let assets = run.assets;
    let stage = document_stage(assets, None).await?;
    let next = preflight_documents(&mut reader, stage).await?;
    write_assets(run, job, next, reader, tally).await?;
    let rehashed = std::mem::take(&mut tally.rehashed);
    let mut reader = open()?;
    let stage = document_stage(assets, Some(&rehashed)).await?;
    // The rest of the archive was read by the first pass; dropping the
    // reader cancels its thread.
    write_documents(assets.store, job, &mut reader, (&stage, run.budget), tally).await?;
    Ok(())
}

/// Check one line at a time in the existing archive scan. Only the writer
/// counts lines and skipped documents toward the job's final report.
async fn preflight_documents(
    reader: &mut ArchiveReader,
    stage: DocumentStage<'_>,
) -> Result<Option<ArchiveEntry>> {
    let mut system = SystemDocumentTotals::default();
    loop {
        match reader.next_for_import().await.transpose()? {
            Some(ArchiveEntry::Document { line, raw, .. }) => {
                stage.inspect(line, &raw, &mut system)?;
            }
            other => return Ok(other),
        }
    }
}

/// The document stage of `assets.ds`, with its project's dataset names.
async fn document_stage<'a, B, C, D>(
    assets: &AssetStage<'a, B, C, D>,
    rehashed: Option<&'a HashMap<AssetId, AssetId>>,
) -> Result<DocumentStage<'a>> {
    let project = &assets.ds.scope.project;
    let datasets: HashSet<String> = assets
        .store
        .catalog()
        .datasets(project)
        .await?
        .into_iter()
        .map(|row| row.name.to_string())
        .collect();
    Ok(DocumentStage {
        options: assets.options,
        project,
        datasets,
        rehashed,
    })
}
