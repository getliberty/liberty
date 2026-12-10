//! `assets.json` into the job's `public.import_asset_fields` rows: the
//! archive's entries stream through a bounded channel into
//! `Store::stage_asset_fields` (one transaction, binary `COPY` in bounded
//! batches), so no stage holds the map. Between the two, at most
//! [`FIELD_CAPACITY`] entries and `ImportLimits::pipeline_bytes` of them
//! (one larger entry passes alone; the same [`ByteBudget`] as the document
//! lines). `O(entries bytes)` time, `O(pipeline_bytes + largest entry)`
//! memory here.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use liberty_assets::ExportedAssetFields;
use liberty_store::{
    AssetFieldKey, DocumentBody, ImportError, ImportJob, StagedAssetFields, Store, StoreError,
};
use liberty_value::Value;
use tokio::sync::mpsc;

use crate::archive::{ArchiveEntry, ArchiveReader, AssetSection};
use crate::budget::{ByteBudget, Room};
use crate::{Error, Result};

/// A staged entry and its room in the byte budget.
type Field = (StagedAssetFields, Room);

/// Entries in flight between the archive and the `COPY` batches.
const FIELD_CAPACITY: usize = 64;

/// Stages `first` and the `assets.json` entries after it; returns the
/// first entry that is not one (the first asset file), or `None` at the
/// archive's end. A document after `assets.json` is out of order.
pub(crate) async fn stage_fields(
    store: &Store,
    job: &ImportJob,
    first: (AssetFieldKey, ExportedAssetFields),
    reader: &mut ArchiveReader,
    budget: &ByteBudget,
) -> Result<Option<ArchiveEntry>> {
    let (tx, rx) = mpsc::channel(FIELD_CAPACITY);
    let aborted = Arc::new(AtomicBool::new(false));
    let entries = FieldEntries {
        rx,
        aborted: Arc::clone(&aborted),
        room: None,
        done: false,
    };
    let feed = feed(first, reader, (tx, budget), &aborted);
    let (fed, staged) = tokio::join!(feed, store.stage_asset_fields(job, entries));
    match (fed, staged) {
        (Err(Error::WriterStopped { .. }) | Ok(_), Err(error)) => Err(error.into()),
        (Err(error), _) => Err(error),
        (Ok(next), Ok(_)) => Ok(next),
    }
}

/// Sends `first` and every following `assets.json` entry into `tx`, each
/// once `budget` has room for it. On an archive error it marks `aborted`
/// before dropping `tx`, so the staging transaction rolls back instead of
/// committing a partial map.
async fn feed(
    first: (AssetFieldKey, ExportedAssetFields),
    reader: &mut ArchiveReader,
    (tx, budget): (mpsc::Sender<Field>, &ByteBudget),
    aborted: &AtomicBool,
) -> Result<Option<ArchiveEntry>> {
    let mut next = Some(first);
    loop {
        if let Some((key, fields)) = next.take() {
            let staged =
                staged(key, fields).inspect_err(|_| aborted.store(true, Ordering::Release))?;
            let room = budget
                .take(staged.fields.as_json().len() as u64)
                .await
                .inspect_err(|_| aborted.store(true, Ordering::Release))?;
            if tx.send((staged, room)).await.is_err() {
                return Err(Error::WriterStopped {
                    stage: "assets.json",
                });
            }
        }
        match reader.next().await {
            None => return Ok(None),
            Some(Ok(ArchiveEntry::AssetFields { key, fields })) => next = Some((key, fields)),
            Some(Ok(ArchiveEntry::Document { line, .. })) => {
                aborted.store(true, Ordering::Release);
                return Err(document_after_fields(line));
            }
            Some(Ok(asset @ ArchiveEntry::Asset { .. })) => return Ok(Some(asset)),
            Some(Err(error)) => {
                aborted.store(true, Ordering::Release);
                return Err(error);
            }
        }
    }
}

/// One entry as the store stages it: its fields' JSON text.
fn staged(key: AssetFieldKey, fields: ExportedAssetFields) -> Result<StagedAssetFields> {
    let text = Value::Object(fields.into_object()).to_json_string();
    Ok(StagedAssetFields {
        key,
        fields: DocumentBody::from_json(text)?,
    })
}

/// The staged entries as the store's iterator: blocking receives (the
/// store drives it on its blocking pool). An entry's room is given back
/// when the next one is taken (the store has copied it into its batch).
struct FieldEntries {
    rx: mpsc::Receiver<Field>,
    aborted: Arc<AtomicBool>,
    room: Option<Room>,
    done: bool,
}

impl Iterator for FieldEntries {
    type Item = std::result::Result<StagedAssetFields, StoreError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.room = None;
        if self.done {
            return None;
        }
        if let Some((entry, room)) = self.rx.blocking_recv() {
            self.room = Some(room);
            return Some(Ok(entry));
        }
        self.done = true;
        self.aborted.load(Ordering::Acquire).then(|| {
            Err(ImportError::InputAborted {
                input: "assets.json",
            }
            .into())
        })
    }
}

pub(crate) fn document_after_fields(line: u64) -> Error {
    AssetSection::Fields.out_of_order(format!("data.ndjson line {line}"))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use liberty_core::ImportLimits;
    use tar::{Builder, Header};
    use tokio::sync::mpsc;

    use super::{ByteBudget, FIELD_CAPACITY, feed};
    use crate::archive::{ArchiveEntry, ArchiveReader};

    /// An export tar whose `assets.json` holds `n` entries of about 3 KB.
    fn assets_json_tar(n: u8) -> Vec<u8> {
        let entries: Vec<String> = (0..n)
            .map(|i| format!("\"image-{i:040x}\":{{\"title\":\"{}\"}}", "x".repeat(3000)))
            .collect();
        let json = format!("{{{}}}", entries.join(","));
        let mut builder = Builder::new(Vec::new());
        for (path, bytes) in [
            (
                "export/data.ndjson",
                &b"{\"_id\":\"a\",\"_type\":\"t\"}\n"[..],
            ),
            ("export/assets.json", json.as_bytes()),
        ] {
            let mut header = Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, path, bytes).unwrap();
        }
        builder.into_inner().unwrap()
    }

    #[tokio::test]
    async fn entries_wait_for_room_in_the_byte_budget() {
        let limits = ImportLimits::DEFAULT;
        let mut reader = ArchiveReader::from_reader(Cursor::new(assets_json_tar(10)), limits);
        let first = loop {
            match reader.next().await.unwrap().unwrap() {
                ArchiveEntry::AssetFields { key, fields } => break (key, fields),
                ArchiveEntry::Document { .. } | ArchiveEntry::Asset { .. } => {}
            }
        };
        let budget = ByteBudget::new(4096);
        let (tx, rx) = mpsc::channel(FIELD_CAPACITY);
        let aborted = AtomicBool::new(false);
        // Nothing receives: the feeder must stop once the budget is full.
        let fed = tokio::time::timeout(
            Duration::from_millis(200),
            feed(first, &mut reader, (tx, &budget), &aborted),
        )
        .await;
        assert!(fed.is_err(), "the feeder waits for room");
        assert!(
            rx.len() <= 2,
            "{} entries of 3 KB held under 4 KiB",
            rx.len()
        );
    }
}
