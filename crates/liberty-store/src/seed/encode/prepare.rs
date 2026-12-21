//! Import validation and system fields of one document, before any SQL:
//! it must be an object with a valid string `_id` and a valid `_type`
//! (`DocumentType`, the rule every write path applies), and hold no U+0000
//! (`liberty_value::json_nul_at`; `jsonb` cannot store it); `_rev` becomes the
//! import's transaction id and missing timestamps the import's time.
//! (Duplicate ids and batching: `seed::encode::batch`.)
//!
//! Complexity: `O(document size)`: one parse, one scan, one serialisation.

use liberty_core::{AssetId, DocumentId, DocumentType, TransactionId};
use liberty_value::json_nul_at;
use serde_json::{Map, Value};

use super::timestamps::Stamp;
use crate::documents::DocumentBody;
use crate::error::StoreError;

/// A validated document with its system fields set. Validation still parses
/// with `serde_json`; the effects re-parse `json` into `liberty_value`
/// (one extra parse per imported document until migration step 4 moves the
/// store onto `liberty_value`; code-audit row 35).
#[derive(Debug)]
pub(crate) struct Prepared {
    /// Its 0-based index in the import's input.
    pub(crate) index: usize,
    /// The validated `_id` (the `documents.id` column).
    pub(crate) id_text: String,
    /// The `_type` (the `documents.type` column).
    pub(crate) type_name: DocumentType,
    /// The document as written to `documents.body`.
    pub(crate) json: String,
    pub(crate) created: Stamp,
    pub(crate) updated: Stamp,
    /// The asset ids it points at (`seed::asset_refs`), set by the batch.
    pub(crate) asset_refs: Vec<AssetId>,
}

/// Validates document number `index` (0-based) of the import and sets
/// `_rev` to `transaction` and missing `_createdAt`/`_updatedAt` to `now`.
pub(crate) fn prepare(
    doc: &DocumentBody,
    index: usize,
    transaction: &TransactionId,
    now: &Stamp,
) -> Result<Prepared, StoreError> {
    let position = || format!("(document {} of the import)", index + 1);
    let value: Value = serde_json::from_str(doc.as_json()).map_err(|error| {
        StoreError::invalid_document(&position(), format!("not valid JSON: {error}"))
    })?;
    let Value::Object(mut fields) = value else {
        return Err(StoreError::invalid_document(
            &position(),
            "not a JSON object",
        ));
    };
    let id_text = match fields.get("_id") {
        Some(Value::String(id)) => id.clone(),
        _ => {
            return Err(StoreError::invalid_document(
                &position(),
                "`_id` must be a string",
            ));
        }
    };
    if let Err(error) = id_text.parse::<DocumentId>() {
        return Err(StoreError::invalid_document(
            &id_text,
            format!("invalid `_id`: {error}"),
        ));
    }
    let type_name = type_name(&fields, &id_text)?;
    if let Some(at) = json_nul_at(doc.as_json()) {
        return Err(StoreError::invalid_document(
            &id_text,
            format!("contains U+0000 at byte {at}, which cannot be stored"),
        ));
    }
    let created = stamp(&mut fields, "_createdAt", &id_text, now)?;
    let updated = stamp(&mut fields, "_updatedAt", &id_text, now)?;
    fields.insert("_rev".to_owned(), Value::String(transaction.to_string()));
    let value = Value::Object(fields);
    Ok(Prepared {
        index,
        json: value.to_string(),
        id_text,
        type_name,
        created,
        updated,
        asset_refs: Vec::new(),
    })
}

fn type_name(fields: &Map<String, Value>, id: &str) -> Result<DocumentType, StoreError> {
    match fields.get("_type") {
        Some(Value::String(name)) => name
            .parse()
            .map_err(|error| StoreError::invalid_document(id, format!("invalid `_type`: {error}"))),
        _ => Err(StoreError::invalid_document(id, "`_type` must be a string")),
    }
}

/// The given timestamp field, or `now` written into the document.
fn stamp(
    fields: &mut Map<String, Value>,
    name: &str,
    id: &str,
    now: &Stamp,
) -> Result<Stamp, StoreError> {
    match fields.get(name) {
        Some(Value::String(text)) => Stamp::given(text)
            .map_err(|error| StoreError::invalid_document(id, format!("`{name}` is {error}"))),
        Some(_) => Err(StoreError::invalid_document(
            id,
            format!("`{name}` must be a string"),
        )),
        None => {
            fields.insert(name.to_owned(), Value::String(now.text.clone()));
            Ok(now.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::KeyColumnBounds;
    use time::OffsetDateTime;

    use super::*;

    fn run(text: &str) -> Result<Prepared, StoreError> {
        let doc = DocumentBody::from_json(text.to_owned()).unwrap();
        let now = Stamp::canonical(OffsetDateTime::UNIX_EPOCH).unwrap();
        prepare(&doc, 0, &"tx1".parse().unwrap(), &now)
    }

    fn reason(text: &str) -> String {
        match run(text) {
            Err(StoreError::InvalidDocument { reason, .. }) => reason,
            other => panic!("expected InvalidDocument, got {other:?}"),
        }
    }

    #[test]
    fn sets_rev_and_missing_timestamps_keeping_key_order() {
        let doc = run(
            r#"{"_type":"t","_id":"a","z":1,"_createdAt":"2020-01-01T00:00:00Z","_rev":"old"}"#,
        )
        .unwrap();
        assert_eq!(
            doc.json,
            r#"{"_type":"t","_id":"a","z":1,"_createdAt":"2020-01-01T00:00:00Z","_rev":"tx1","_updatedAt":"1970-01-01T00:00:00Z"}"#
        );
    }

    #[test]
    fn rejects_invalid_documents() {
        assert!(reason("[1]").contains("object"));
        assert!(reason(r#"{"_id":5,"_type":"t"}"#).contains("_id"));
        assert!(reason(r#"{"_id":"a b","_type":"t"}"#).contains("invalid `_id`"));
        assert!(reason(r#"{"_id":"a"}"#).contains("_type"));
        assert!(
            reason(r#"{"_id":"a","_type":"t","x":[{"y":"\u0000"}]}"#).contains("U+0000 at byte 34")
        );
        assert!(reason(r#"{"_id":"a","_type":"t","_updatedAt":"now"}"#).contains("RFC 3339"));
    }

    /// The seed import applies `DocumentType`'s rule, as every write path
    /// does: same verdict for each probe.
    #[test]
    fn type_verdict_is_document_types() {
        let overlong = "t".repeat(KeyColumnBounds::MAX_TYPE_BYTES + 1);
        for kind in ["", " ", "post", r"a\u0000b", overlong.as_str()] {
            let accepted = run(&format!(r#"{{"_id":"a","_type":"{kind}"}}"#)).is_ok();
            let decoded: String = serde_json::from_str(&format!(r#""{kind}""#)).unwrap();
            assert_eq!(accepted, DocumentType::check(&decoded).is_ok(), "{kind:?}");
        }
    }

    /// The `type` column is a B-tree key: a longer `_type` is refused here,
    /// not by the database (audit `store/unbounded-btree-key-columns`).
    #[test]
    fn rejects_a_type_longer_than_the_key_column_bound() {
        let at = |len: usize| format!(r#"{{"_id":"a","_type":"{}"}}"#, "t".repeat(len));
        assert!(run(&at(KeyColumnBounds::MAX_TYPE_BYTES)).is_ok());
        assert!(reason(&at(KeyColumnBounds::MAX_TYPE_BYTES + 1)).contains("_type is longer"));
    }
}
