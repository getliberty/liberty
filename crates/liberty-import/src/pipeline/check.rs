//! Scan an archive without a job, target dataset or blob store.
//! - `releases`: validate definitions and reconcile version scopes in either order.
//! - `assets`: reconcile source IDs with verified files.
//! - `index`: typed source rows, duplicate detection and missing samples.
//! - `documents`: match content IDs, types and revisions.

use std::collections::{BTreeMap, HashMap, hash_map::Entry};

use liberty_core::AssetId;

use crate::archive::{ArchiveEntry, ArchiveReader};
use crate::document::{Analysis, RemoteAssets};
use crate::report::{ArchiveCheck, ArchiveLocation, SAMPLE, Sampled};
use crate::{Result, SystemDocuments, TransformOptions};

mod assets;
mod documents;
mod index;
mod releases;

pub use index::InventoryError;

/// Optional independent source projections for offline export reconciliation.
#[derive(Debug, Default)]
pub struct InventorySources {
    /// NDJSON image and file IDs.
    pub assets: Option<ArchiveReader>,
    /// NDJSON content identities, including drafts and versions.
    pub documents: Option<ArchiveReader>,
}

/// Scan a source with the same reader and default document policies as
/// [`super::import_archive`]. No job, storage credentials or target access needed.
/// Checks archive structure, document transforms and asset byte lengths
/// and hashes, including local pointers without matching files. The import
/// still checks media formats, existing assets and document writes. Malformed
/// entries stop the scan. Hash mismatches, missing local files, remote
/// pointers and unsupported definitions are counted across the whole archive.
/// Tar input streams in linear time with bounded buffers.
/// Extracted directories also retain entry names for deterministic traversal
/// and sort each directory with O(n log n) comparisons.
pub async fn check_archive(
    reader: ArchiveReader,
    literal_cdn_hosts: &[&str],
) -> Result<ArchiveCheck> {
    check_archive_with_inventory(reader, literal_cdn_hosts, InventorySources::default()).await
}

/// Check the archive and reconcile the requested source projections in one
/// pass. Each index is bounded by the reader's pipeline byte budget.
pub async fn check_archive_with_inventory(
    mut reader: ArchiveReader,
    literal_cdn_hosts: &[&str],
    sources: InventorySources,
) -> Result<ArchiveCheck> {
    let bytes = reader.limits.pipeline_bytes;
    let mut source = match sources.assets {
        Some(list) => Some(assets::Inventory::read(list, bytes).await?),
        None => None,
    };
    let mut documents = match sources.documents {
        Some(list) => Some(documents::Inventory::read(list, bytes).await?),
        None => None,
    };
    let transform = TransformOptions {
        literal_cdn_hosts,
        ..TransformOptions::default()
    };
    let mut report = ArchiveCheck::default();
    let mut assets = RequiredAssets::new(bytes);
    let mut releases = releases::Inventory::new(reader.limits.max_system_documents)?;
    while let Some(entry) = reader.next_for_import().await {
        match entry? {
            ArchiveEntry::Document { line, raw, .. } if report.asset_files == 0 => {
                if report.asset_fields != 0 {
                    return Err(crate::asset::document_after_fields(line));
                }
                check_document(
                    &mut report,
                    &mut assets,
                    &mut releases,
                    documents.as_mut(),
                    line,
                    &raw,
                    &transform,
                )?;
            }
            ArchiveEntry::AssetFields { key, .. } if report.asset_files == 0 => {
                if let Some(index) = &mut source {
                    index.metadata(key)?;
                }
                report.asset_fields += 1;
            }
            entry => check_file(entry, &mut report, &mut assets, source.as_mut()).await?,
        }
    }
    report.document_inventory = documents.map(documents::Inventory::finish);
    report.asset_inventory = source.map(assets::Inventory::finish);
    report.missing_assets = first_examples(assets.pending);
    report.unmatched_releases = releases.unmatched();
    Ok(report)
}

async fn check_file(
    entry: ArchiveEntry,
    report: &mut ArchiveCheck,
    assets: &mut RequiredAssets,
    source: Option<&mut assets::Inventory>,
) -> Result<()> {
    let (id, hash) = crate::asset::check_asset(entry).await?;
    assets.pending.remove(&id);
    report.asset_files += 1;
    let verified = hash == id.sha1;
    if !verified {
        report.mismatched_assets.push(id.clone());
    }
    if let Some(index) = source {
        index.match_metadata(liberty_store::AssetFieldKey {
            family: id.kind.family(),
            sha1: hash,
        });
        index.file(id, verified)?;
    }
    Ok(())
}

fn check_document(
    report: &mut ArchiveCheck,
    assets: &mut RequiredAssets,
    releases: &mut releases::Inventory,
    documents: Option<&mut documents::Inventory>,
    line: u64,
    raw: &str,
    transform: &TransformOptions<'_>,
) -> Result<()> {
    report.documents += 1;
    let mut remote = RemoteAssets::Count(0);
    let analyzed = crate::document::analyze(
        line,
        raw,
        SystemDocuments::default(),
        transform,
        &mut report.system_documents,
        &mut remote,
        |id, doc| match documents {
            Some(inventory) => inventory.document(id, doc, line),
            None => Ok(()),
        },
    )?;
    match analyzed {
        Analysis::Skipped => {}
        Analysis::Definition { id, doc } => releases.definition(report, id, doc, line)?,
        Analysis::Content { id, doc, summary } => {
            releases.version(report, &id, &doc, line)?;
            if matches!(remote, RemoteAssets::Count(1..)) {
                report.remote_documents.push(ArchiveLocation {
                    id: id.to_string(),
                    line,
                });
            }
            assets.require(summary.restored_assets, line)?;
            report.cross_dataset_references += summary.cross_datasets.len() as u64;
            report.literal_cdn_urls += summary.literal_cdn_urls as u64;
        }
    }
    Ok(())
}

/// The exporter writes all documents before any files. This index grows only
/// during the document phase and shrinks as files arrive. A plain asset
/// reference is target-dependent. Only restored local pointers require files.
struct RequiredAssets {
    pending: HashMap<AssetId, u64>,
    limit: u64,
}

impl RequiredAssets {
    fn new(bytes: u64) -> Self {
        // Charge the inline key and ordinal against one pipeline buffer.
        // Hash table slack and bounded extensions add a constant factor.
        Self {
            pending: HashMap::new(),
            limit: bytes / size_of::<(AssetId, u64)>() as u64,
        }
    }

    /// Expected O(1) per pointer, independent of how often the asset occurs.
    fn require(&mut self, ids: Vec<AssetId>, line: u64) -> Result<()> {
        for id in ids {
            let ordinal = self.pending.len() as u64;
            if let Entry::Vacant(slot) = self.pending.entry(id) {
                if ordinal >= self.limit {
                    return Err(InventoryError::Assets {
                        limit: self.limit,
                        line,
                    }
                    .into());
                }
                slot.insert(ordinal);
            }
        }
        Ok(())
    }
}

/// Recover the earliest examples without sorting or copying the index.
/// O(m log SAMPLE) time for m unmatched IDs and O(SAMPLE) extra space.
fn first_examples<T>(pending: impl IntoIterator<Item = (T, u64)>) -> Sampled<T> {
    let mut total = 0;
    let mut first = BTreeMap::new();
    for (id, ordinal) in pending {
        total += 1;
        if first.len() < SAMPLE.get()
            || first
                .last_key_value()
                .is_some_and(|(&last, _)| ordinal < last)
        {
            first.insert(ordinal, id);
            if first.len() > SAMPLE.get() {
                first.pop_last();
            }
        }
    }
    Sampled {
        total,
        first: first.into_values().collect(),
    }
}
