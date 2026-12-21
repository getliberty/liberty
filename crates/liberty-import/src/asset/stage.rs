//! The archive's asset files through the upload path, at most
//! `asset_concurrency` in flight. The archive is sequential, so one body
//! streams at a time; the uploads in flight overlap the claim, blob put and
//! document commit of earlier assets with the read of the next.
//! `O(asset bytes)` time; memory: the upload path's own budget
//! (`upload_memory_bytes`) plus `O(asset_concurrency)` futures.
//!
//! The stage keeps within what the upload path holds at once
//! (`UploadCapacity`), so it waits instead of being refused as busy: an
//! image takes room for its buffer (`UploadCapacity::image_bytes` of its
//! declared size), a file for the blob store's part buffers while it
//! streams to staging (`UploadCapacity::file_bytes`), from a
//! [`ByteBudget`] of the upload memory before its upload starts, and at
//! most `compute_slots` uploads are in flight.

use std::collections::HashSet;
use std::pin::pin;

use futures_util::stream::{self, StreamExt as _};
use liberty_assets::{
    AssetCatalog, AssetDocuments, BlobStore, UploadCapacity, UploadService, WireHasher,
};
use liberty_core::{AssetFamily, AssetId, Sha1Hex};
use liberty_store::{DatasetHandle, ImportJob, Store};

use super::upload::{Uploaded, upload_one};
use crate::archive::{ArchiveEntry, ArchiveReader, AssetBody, AssetSection};
use crate::budget::ByteBudget;
use crate::options::ImportOptions;
use crate::report::archive_path;
use crate::tally::Tally;
use crate::{Error, Result};

/// What the asset stage writes with.
#[derive(Debug)]
pub(crate) struct AssetStage<'a, B, C, D> {
    pub(crate) store: &'a Store,
    pub(crate) uploads: Option<&'a UploadService<B, C, D>>,
    pub(crate) ds: &'a DatasetHandle,
    pub(crate) options: &'a ImportOptions,
    pub(crate) selection: AssetSelection,
}

/// Which of the archive's asset files the stage uploads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssetSelection {
    /// Every one.
    All,
    /// Those a document the job wrote points at (`--missing`, as
    /// `IMP/importFromArray.ts:99-110`: the assets of documents that
    /// already existed are not uploaded). Needs the documents written
    /// first, so a rehash import (assets first) uploads all.
    Referenced,
}

/// How the stage tells which asset files to upload.
enum Chosen {
    All,
    /// These: read once, as every document is written by now.
    Held(HashSet<AssetId>),
    /// Those the store says are referenced, asked one by one.
    Asked,
}

impl Chosen {
    /// Holds at most `held` ids (`ImportLimits::max_held_references`).
    async fn of(
        selection: AssetSelection,
        held: u32,
        store: &Store,
        job: &ImportJob,
    ) -> Result<Self> {
        Ok(match selection {
            AssetSelection::All => Self::All,
            AssetSelection::Referenced => store
                .referenced_import_assets(job, held)
                .await?
                .map_or(Self::Asked, Self::Held),
        })
    }

    async fn includes(&self, id: &AssetId, store: &Store, job: &ImportJob) -> Result<bool> {
        Ok(match self {
            Self::All => true,
            Self::Held(ids) => ids.contains(id),
            Self::Asked => store.is_import_asset_referenced(job, id).await?,
        })
    }
}

/// Uploads `first` and every asset file after it in `reader`; anything
/// else after the first asset file is out of order. Stops at the first
/// error; content refusals are counted in `tally` instead.
pub(crate) async fn upload_assets<B, C, D>(
    stage: &AssetStage<'_, B, C, D>,
    job: &ImportJob,
    first: ArchiveEntry,
    reader: ArchiveReader,
    tally: &mut Tally,
) -> Result<()>
where
    B: BlobStore,
    C: AssetCatalog,
    D: AssetDocuments,
{
    let capacity = stage.uploads.map(UploadService::capacity);
    let room = ByteBudget::new(capacity.map_or(u64::MAX, |c| c.memory_bytes));
    let concurrency = capacity.map_or(1, |c| c.compute_slots.max(1));
    let concurrency = stage.options.asset_concurrency.get().min(concurrency);
    let rest = stream::unfold(reader, |mut reader| async move {
        reader.next().await.map(|entry| (entry, reader))
    });
    let room = &room;
    let chosen = &Chosen::of(
        stage.selection,
        stage.options.limits.max_held_references,
        stage.store,
        job,
    )
    .await?;
    let results = stream::once(async { Ok(first) })
        .chain(rest)
        .map(|entry| async move { one_asset((stage, chosen), job, entry?, room, capacity).await })
        .buffer_unordered(concurrency);
    let mut results = pin!(results);
    while let Some(result) = results.next().await {
        let (id, outcome): (AssetId, Uploaded) = result?;
        tally.uploaded(id, outcome)?;
        if let Some(progress) = &stage.options.progress {
            progress.processed_asset();
        }
    }
    Ok(())
}

/// Uploads one archive entry (or drains it when the selection leaves it
/// out), within `room`; a refused upload is marked in the job's asset rows,
/// so the missing-asset query does not list it again.
async fn one_asset<B, C, D>(
    (stage, chosen): (&AssetStage<'_, B, C, D>, &Chosen),
    job: &ImportJob,
    entry: ArchiveEntry,
    room: &ByteBudget,
    capacity: Option<UploadCapacity>,
) -> Result<(AssetId, Uploaded)>
where
    B: BlobStore,
    C: AssetCatalog,
    D: AssetDocuments,
{
    let (id, declared, body) = asset_of(entry)?;
    if !chosen.includes(&id, stage.store, job).await? {
        body.drain().await?;
        return Ok((id, Uploaded::NotReferenced));
    }
    let Some(uploads) = stage.uploads else {
        return Err(Error::AssetStorageMissing {
            asset: archive_path(&id),
        });
    };
    let held = room.take(buffer_bytes(&id, declared, capacity)).await?;
    let mismatched = stage.options.mismatched_assets;
    let outcome = upload_one(stage.store, uploads, stage.ds, job, &id, body, mismatched).await?;
    drop(held);
    if matches!(outcome, Uploaded::Failed(_)) {
        stage.store.record_failed_import_asset(job, &id).await?;
    }
    Ok((id, outcome))
}

/// The upload memory asset `id` of `declared` bytes may hold
/// (`UploadCapacity::image_bytes`, `UploadCapacity::file_bytes`); nothing
/// without an upload path.
fn buffer_bytes(id: &AssetId, declared: u64, capacity: Option<UploadCapacity>) -> u64 {
    match (id.kind.family(), capacity) {
        (AssetFamily::Image, Some(capacity)) => capacity.image_bytes(declared),
        (AssetFamily::File, Some(capacity)) => capacity.file_bytes(declared),
        (_, None) => 0,
    }
}

/// The id, declared size and body of an asset file entry; any other entry
/// is out of order.
fn asset_of(entry: ArchiveEntry) -> Result<(AssetId, u64, AssetBody)> {
    match entry {
        ArchiveEntry::Asset {
            id,
            declared_size,
            body,
            ..
        } => Ok((id, declared_size, body)),
        ArchiveEntry::Document { line, .. } => {
            Err(AssetSection::Files.out_of_order(format!("data.ndjson line {line}")))
        }
        ArchiveEntry::AssetFields { key, .. } => {
            Err(AssetSection::Files.out_of_order(format!("assets.json entry {key}")))
        }
    }
}

/// Check the wire digest in the export name without deriving a storage
/// key. O(bytes) time and O(1) additional space. A changing file
/// invalidates the scan. Return both the declared ID and actual digest.
pub(crate) async fn check_asset(entry: ArchiveEntry) -> Result<(AssetId, Sha1Hex)> {
    let (id, declared, mut body) = asset_of(entry)?;
    let mut hasher = WireHasher::new(declared);
    while let Some(chunk) = body.next_chunk().await {
        hasher.update(&chunk?).map_err(|error| Error::Io {
            context: archive_path(&id),
            source: std::io::Error::other(error),
        })?;
    }
    Ok((id, hasher.finish()))
}
