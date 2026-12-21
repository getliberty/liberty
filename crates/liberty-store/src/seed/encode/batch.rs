//! The blocking (CPU) stages of an import, one bounded batch at a time:
//! reading and validating documents from the source ([`read_batch`]), then
//! turning them into `COPY` payloads with their mendoza effects
//! ([`encode`]). Both run on tokio's blocking pool, never on an async
//! worker.
//!
//! Memory: a batch holds at most [`BATCH_BYTES`] of input JSON, or one
//! document when a single document is larger; its parsed trees are dropped
//! by [`encode`], which leaves only the two payloads (stored text plus
//! effect text). An import therefore holds `O(BATCH_BYTES + largest
//! document)`, independent of its total size.

use std::collections::{HashMap, HashSet};

use liberty_core::{AssetId, DocumentId, TransactionId};
use liberty_value::Value as DocValue;

use super::copy::BinaryRows;
use super::prepare::{Prepared, prepare};
use super::timestamps::Stamp;
use crate::access::is_system_group_id;
use crate::documents::shadow::shadow;
use crate::error::StoreError;
use crate::seed::asset_refs::ImportDocument;
use crate::seed::job::{DocumentNumber, SkippedDocument};

/// Input JSON per batch (the documents' text as read).
pub(crate) const BATCH_BYTES: usize = 1 << 20;

/// Validated documents of one batch, in source order.
#[derive(Debug)]
pub(crate) struct Batch {
    pub(crate) docs: Vec<Prepared>,
    /// Projected `_.groups.*` documents it read and does not write: they are
    /// read-only projections of the roles (`access::system_groups`), so no
    /// bulk import (`liberty seed`, `liberty import`) stores one.
    pub(crate) projected: Vec<SkippedDocument>,
    /// Documents read (written, skipped or projected).
    pub(crate) read: usize,
    /// Input bytes read for it (the documents' text).
    pub(crate) bytes: usize,
}

/// A document's state before the import: its revision and stored body.
#[derive(Debug)]
pub(crate) struct Previous {
    pub(crate) rev: String,
    pub(crate) body: String,
}

/// The `COPY` payloads of one batch.
#[derive(Debug)]
pub(crate) struct Encoded {
    /// Rows of `documents (dataset_id, id, type, rev, body, idx,
    /// created_at, updated_at)`.
    pub(crate) documents: Vec<u8>,
    /// Rows of the staging table `(ord, id, prev_rev, effect)`.
    pub(crate) staging: Vec<u8>,
    /// Rows `(asset_id)` of the asset ids its documents point at, when any
    /// does (`seed::asset_refs`).
    pub(crate) refs: Option<Vec<u8>>,
}

/// Reads the next batch of about `limit` (at most [`BATCH_BYTES`]) input
/// bytes from `source`; `Ok(None)` once it is exhausted. `start` is the
/// import-wide index of the batch's first document. A repeated `_id`
/// within the batch is refused here; across batches the import detects it
/// when the row it finds carries one of its own transactions
/// (`seed::mode`).
pub(crate) fn read_batch<I, D, E>(
    source: &mut I,
    start: usize,
    limit: usize,
    transaction: &TransactionId,
    now: &Stamp,
) -> Result<Option<Batch>, StoreError>
where
    I: Iterator<Item = Result<D, E>>,
    D: Into<ImportDocument>,
    StoreError: From<E>,
{
    let mut batch = Batch {
        docs: Vec::new(),
        projected: Vec::new(),
        read: 0,
        bytes: 0,
    };
    let mut seen = HashSet::new();
    while batch.bytes < limit.min(BATCH_BYTES) {
        let Some(doc) = source.next() else { break };
        let doc: ImportDocument = doc?.into();
        batch.bytes += doc.body.as_json().len();
        let mut prepared = prepare(&doc.body, start + batch.read, transaction, now)?;
        prepared.asset_refs = doc.asset_refs;
        batch.read += 1;
        if !seen.insert(prepared.id_text.clone()) {
            return Err(duplicate(&prepared.id_text));
        }
        if is_system_group_id(&prepared.id_text) {
            batch.projected.push(SkippedDocument {
                id: parse_id(&prepared.id_text)?,
                document: DocumentNumber::of_index(prepared.index),
            });
            continue;
        }
        batch.docs.push(prepared);
    }
    Ok((batch.read > 0).then_some(batch))
}

/// Encodes `batch` (dropping its parsed trees as it goes): document rows
/// for `dataset_id`, and staging rows numbered from `start` with the
/// replaced revision (`''` = created) and the effect pair from the
/// previous body (or `null`) to the new one.
pub(crate) fn encode(
    batch: Batch,
    previous: &HashMap<String, Previous>,
    dataset_id: i32,
    start: usize,
    transaction: &TransactionId,
) -> Result<Encoded, StoreError> {
    let input: usize = batch.docs.iter().map(|doc| doc.json.len()).sum();
    let mut documents = BinaryRows::with_capacity(input + batch.docs.len() * 96);
    let mut staging = BinaryRows::with_capacity(input + batch.docs.len() * 64);
    let mut refs = AssetRefRows::default();
    for (offset, doc) in batch.docs.into_iter().enumerate() {
        let id = doc.id_text.as_str();
        let (prev_rev, before) = match previous.get(id) {
            Some(prev) => (prev.rev.as_str(), stored_value(id, &prev.body)?),
            None => ("", DocValue::Null),
        };
        let after = stored_value(id, &doc.json)?;
        let effect = effect(id, &before, &after)?;
        let idx = shadow(&after).to_json_string();
        drop(before);
        drop(after);
        documents.row(8);
        documents.int4(dataset_id);
        documents.text(id, id)?;
        documents.text(doc.type_name.as_str(), id)?;
        documents.text(transaction.as_str(), id)?;
        documents.text(&doc.json, id)?;
        documents.jsonb(&idx, id)?;
        documents.timestamptz(doc.created.at, id)?;
        documents.timestamptz(doc.updated.at, id)?;
        let ord = i32::try_from(start + offset).map_err(|error| {
            StoreError::invalid_document(
                id,
                format!("an import holds at most 2^31 documents ({error})"),
            )
        })?;
        staging.row(4);
        staging.int4(ord);
        staging.text(id, id)?;
        staging.text(prev_rev, id)?;
        staging.text(&effect, id)?;
        refs.add(&doc.asset_refs, id)?;
    }
    Ok(Encoded {
        documents: documents.finish(),
        staging: staging.finish(),
        refs: refs.finish(),
    })
}

/// The `(asset_id)` rows of a batch's asset references, built only once
/// a document has one.
#[derive(Default)]
struct AssetRefRows(Option<BinaryRows>);

impl AssetRefRows {
    fn add(&mut self, assets: &[AssetId], id: &str) -> Result<(), StoreError> {
        for asset in assets {
            let rows = self
                .0
                .get_or_insert_with(|| BinaryRows::with_capacity(4 << 10));
            rows.row(1);
            rows.text(&asset.to_string(), id)?;
        }
        Ok(())
    }

    fn finish(self) -> Option<Vec<u8>> {
        self.0.map(BinaryRows::finish)
    }
}

/// `{"apply": <before → after>, "revert": <after → before>}` as text.
fn effect(id: &str, before: &DocValue, after: &DocValue) -> Result<String, StoreError> {
    crate::log::effects_value(before, after)
        .map(|effects| effects.to_json_string())
        .map_err(|error| {
            StoreError::invalid_document(id, format!("cannot compute its mendoza effects: {error}"))
        })
}

/// A body as the shared document value mendoza diffs.
fn stored_value(id: &str, body: &str) -> Result<DocValue, StoreError> {
    body.parse().map_err(
        |error: liberty_value::Error| StoreError::InvalidStoredValue {
            column: "documents.body",
            value: id.to_owned(),
            reason: error.to_string(),
        },
    )
}

/// A validated `_id` (`prepare` checked it) as a [`DocumentId`].
pub(crate) fn parse_id(text: &str) -> Result<DocumentId, StoreError> {
    text.parse()
        .map_err(|error| StoreError::invalid_document(text, format!("invalid `_id`: {error}")))
}

/// The error for an `_id` the import names twice.
pub(crate) fn duplicate(id: &str) -> StoreError {
    StoreError::invalid_document(id, "appears more than once in the import")
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use time::OffsetDateTime;

    use super::*;
    use crate::documents::DocumentBody;

    fn docs(texts: &[&str]) -> std::vec::IntoIter<Result<DocumentBody, Infallible>> {
        texts
            .iter()
            .map(|text| Ok(DocumentBody::from_json((*text).to_owned()).unwrap()))
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn read(texts: &[&str]) -> Result<Option<Batch>, StoreError> {
        let now = Stamp::canonical(OffsetDateTime::UNIX_EPOCH).unwrap();
        read_batch(
            &mut docs(texts),
            0,
            BATCH_BYTES,
            &"tx1".parse().unwrap(),
            &now,
        )
    }

    #[test]
    fn a_batch_stops_after_the_byte_budget() {
        let big = format!(
            r#"{{"_id":"a","_type":"t","s":"{}"}}"#,
            "x".repeat(BATCH_BYTES)
        );
        let small = r#"{"_id":"b","_type":"t"}"#;
        let mut source = docs(&[&big, small]);
        let now = Stamp::canonical(OffsetDateTime::UNIX_EPOCH).unwrap();
        let tx = "tx1".parse().unwrap();
        let first = read_batch(&mut source, 0, BATCH_BYTES, &tx, &now)
            .unwrap()
            .unwrap();
        assert_eq!(first.docs.len(), 1, "one oversized document is a batch");
        let second = read_batch(&mut source, 1, BATCH_BYTES, &tx, &now)
            .unwrap()
            .unwrap();
        assert_eq!(second.docs[0].id_text, "b");
        assert!(
            read_batch(&mut source, 2, BATCH_BYTES, &tx, &now)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_repeated_id_in_a_batch_is_refused() {
        let doc = r#"{"_id":"a","_type":"t"}"#;
        assert!(matches!(
            read(&[doc, doc]),
            Err(StoreError::InvalidDocument { reason, .. }) if reason.contains("more than once")
        ));
        assert!(read(&[]).unwrap().is_none());
    }
}
