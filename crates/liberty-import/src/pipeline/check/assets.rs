//! Optional, bounded comparison of source IDs with actual archive files.
//! The source may contain other document fields. Retain only validated IDs.

use std::collections::HashMap;

use liberty_core::AssetId;
use liberty_store::AssetFieldKey;
use serde::Deserialize;

use super::InventoryError;
use super::index::{self, Match, State, pending};
use crate::document::header::object;
use crate::{ArchiveReader, AssetComparison, Result};

#[derive(Deserialize)]
struct Row {
    #[serde(rename = "_id")]
    id: String,
}

fn source_id(raw: &str, line: u64) -> Result<AssetId> {
    let invalid = || InventoryError::SourceRow { line };
    let Ok(row) = object::<Row>(raw, "expected an asset id") else {
        return Err(invalid().into());
    };
    let Ok(id) = row.id.parse::<AssetId>() else {
        return Err(invalid().into());
    };
    if id.to_string() != row.id {
        return Err(invalid().into());
    }
    Ok(id)
}

const SLOT_BYTES: u64 = size_of::<(AssetId, State)>() as u64;

/// Expected O(1) per row/file. Charge one inline slot per distinct asset
/// ID and metadata key against one pipeline buffer. Hash table slack and
/// bounded extension strings add a constant factor.
pub(super) struct Inventory {
    ids: HashMap<AssetId, State>,
    fields: HashMap<AssetFieldKey, State>,
    limit: u64,
    report: AssetComparison,
}

impl Inventory {
    pub(super) async fn read(source: ArchiveReader, bytes: u64) -> Result<Self> {
        let mut inventory = Self {
            ids: HashMap::new(),
            fields: HashMap::new(),
            limit: bytes / SLOT_BYTES,
            report: AssetComparison::default(),
        };
        index::rows(source, |raw, line| {
            let id = source_id(raw, line)?;
            inventory.check_room()?;
            if inventory.ids.insert(id, State::Pending(line, ())).is_some() {
                return Err(InventoryError::DuplicateSource { line }.into());
            }
            Ok(())
        })
        .await?;
        inventory.report.expected = inventory.ids.len() as u64;
        Ok(inventory)
    }

    fn check_room(&self) -> Result<()> {
        check_room(self.ids.len(), self.fields.len(), self.limit)
    }

    pub(super) fn metadata(&mut self, key: AssetFieldKey) -> Result<()> {
        self.check_room()?;
        let ordinal = self.fields.len() as u64;
        if self
            .fields
            .insert(key, State::Pending(ordinal, ()))
            .is_some()
        {
            return Err(InventoryError::DuplicateMetadata { key }.into());
        }
        Ok(())
    }

    /// The exporter keys metadata by downloaded digest, even for a stale
    /// filename. Keep matched entries for duplicate detection and accounting.
    pub(super) fn match_metadata(&mut self, key: AssetFieldKey) {
        if let Some(state) = self.fields.get_mut(&key) {
            *state = State::Seen;
        }
    }

    pub(super) fn file(&mut self, id: AssetId, verified: bool) -> Result<()> {
        match index::observe(&mut self.ids, &id, |count| {
            check_room(count, self.fields.len(), self.limit)
        })? {
            Match::Duplicate => return Err(InventoryError::DuplicateFile { id }.into()),
            Match::Expected(()) => self.report.verified += u64::from(verified),
            Match::Unexpected => self.report.unexpected.push(id),
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> AssetComparison {
        self.report.missing = pending(self.ids);
        self.report.orphan_metadata = pending(self.fields);
        self.report
    }
}

fn check_room(ids: usize, fields: usize, limit: u64) -> Result<()> {
    if (ids + fields) as u64 >= limit {
        return Err(InventoryError::SourceLimit { limit }.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use liberty_core::{AssetId, ImportLimits, Sha1Hex};
    use serde_json::json;

    use super::{ArchiveReader, Inventory, InventoryError, SLOT_BYTES, source_id};
    use crate::{Error, report::SAMPLE};

    fn image(n: u8) -> AssetId {
        let hash = Sha1Hex::from_bytes([n; 20]);
        format!("image-{hash}-10x20-png").parse().unwrap()
    }

    fn inventory(ids: &[AssetId]) -> ArchiveReader {
        let mut lines = Vec::new();
        for id in ids {
            let row = json!({"_id":id.to_string(), "_type":"sanity.imageAsset", "metadata":{"ignored":true}});
            serde_json::to_writer(&mut lines, &row).unwrap();
            lines.push(b'\n');
        }
        ArchiveReader::from_reader(Cursor::new(lines), ImportLimits::DEFAULT)
    }

    #[test]
    fn only_a_named_id_in_a_json_object_can_identify_a_source_asset() {
        let id = image(1).to_string();
        for row in [json!([id]), json!({"_ref":id}), json!({"_id":123})] {
            assert!(matches!(
                source_id(&row.to_string(), 3),
                Err(Error::Inventory(InventoryError::SourceRow { line: 3 }))
            ));
        }
    }

    #[tokio::test]
    async fn a_matching_file_needs_no_extra_slot_at_capacity() {
        let mut index = Inventory::read(inventory(&[image(1)]), SLOT_BYTES)
            .await
            .unwrap();
        index.file(image(1), true).unwrap();
        let key = format!("image-{}", image(1).sha1).parse().unwrap();
        assert!(matches!(
            index.metadata(key),
            Err(Error::Inventory(InventoryError::SourceLimit { limit: 1 }))
        ));
    }

    #[tokio::test]
    async fn matching_metadata_retains_duplicate_detection_and_archive_order() {
        let count = u8::try_from(SAMPLE.get() + 3).unwrap();
        let keys: Vec<_> = (0..count)
            .rev()
            .map(|n| format!("image-{}", image(n).sha1).parse().unwrap())
            .collect();
        let mut index = Inventory::read(inventory(&[]), ImportLimits::DEFAULT.pipeline_bytes)
            .await
            .unwrap();
        for key in &keys {
            index.metadata(*key).unwrap();
        }
        index.match_metadata(keys[0]);
        index.match_metadata(keys[0]);
        let report = index.finish();
        assert_eq!(report.orphan_metadata.total, u64::from(count - 1));
        assert_eq!(report.orphan_metadata.first, &keys[1..=SAMPLE.get()]);

        let mut index = Inventory::read(inventory(&[]), ImportLimits::DEFAULT.pipeline_bytes)
            .await
            .unwrap();
        index.metadata(keys[0]).unwrap();
        index.match_metadata(keys[0]);
        assert!(
            matches!(index.metadata(keys[0]), Err(Error::Inventory(InventoryError::DuplicateMetadata {key})) if key == keys[0])
        );
    }

    #[tokio::test]
    async fn repeated_source_and_archive_ids_are_rejected() {
        let rows = inventory(&[image(1), image(1)]);
        assert!(matches!(
            Inventory::read(rows, 1024).await,
            Err(Error::Inventory(InventoryError::DuplicateSource {
                line: 2
            }))
        ));
        let mut index = Inventory::read(inventory(&[image(1)]), 1024).await.unwrap();
        for id in [image(1), image(2)] {
            index.file(id.clone(), true).unwrap();
            assert!(matches!(
                index.file(id.clone(), true),
                Err(Error::Inventory(InventoryError::DuplicateFile { id: duplicate })) if duplicate == id
            ));
        }
    }

    #[tokio::test]
    async fn excess_source_rows_and_unexpected_files_stop_at_the_same_limit() {
        assert!(matches!(
            Inventory::read(inventory(&[image(1)]), 0).await,
            Err(Error::Inventory(InventoryError::SourceLimit { limit: 0 }))
        ));
        let mut index = Inventory::read(inventory(&[]), 0).await.unwrap();
        assert!(matches!(
            index.file(image(1), true),
            Err(Error::Inventory(InventoryError::SourceLimit { limit: 0 }))
        ));
    }

    #[tokio::test]
    async fn missing_assets_are_counted_in_full_and_sampled_in_source_order() {
        let count = u8::try_from(SAMPLE.get() + 3).unwrap();
        let ids: Vec<_> = (0..count).rev().map(image).collect();
        let mut index = Inventory::read(inventory(&ids), ImportLimits::DEFAULT.pipeline_bytes)
            .await
            .unwrap();
        index.file(ids[0].clone(), true).unwrap();
        index.file(ids[1].clone(), false).unwrap();
        let report = index.finish();
        assert_eq!(report.expected, u64::from(count));
        assert_eq!(report.verified, 1);
        assert_eq!(report.missing.total, u64::from(count - 2));
        assert_eq!(report.missing.first, &ids[2..2 + SAMPLE.get()]);
    }
}
