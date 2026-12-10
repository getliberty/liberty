//! The identity shared by source inventory, import comparison and listener
//! rehearsal. Read only the header, so callers can retain raw JSON for
//! duplicate-key checks and exact numeric comparison in PostgreSQL.

use std::borrow::Cow;

use liberty_core::{DocumentId, DocumentType, Rev};
use serde::Deserialize;
use serde_json::Value;

use super::is_content;

const INVALID_HEADER: &str = "expected valid _id, _rev and _type";

#[derive(Deserialize)]
pub(crate) struct Header<'a> {
    #[serde(rename = "_id")]
    pub(crate) id: DocumentId,
    #[serde(rename = "_rev")]
    pub(crate) rev: Rev,
    #[serde(rename = "_type", borrow)]
    pub(crate) kind: Cow<'a, str>,
}

impl<'a> Header<'a> {
    /// Listener replays can also contain system and asset documents.
    pub(crate) fn parse(body: &'a Value) -> Result<Self, &'static str> {
        Self::deserialize(body)
            .map_err(|error| json_reason(&error, INVALID_HEADER))?
            .validate()
    }

    /// The two operator-supplied raw content files have the same scope as
    /// the pre-import document inventory. Never silently omit a record.
    pub(crate) fn content(raw: &'a str) -> Result<Self, &'static str> {
        let header = object::<Self>(raw, INVALID_HEADER)?.validate()?;
        if !is_content(&header.id, &header.kind) {
            return Err("provide content only, excluding system and asset documents");
        }
        Ok(header)
    }

    fn validate(self) -> Result<Self, &'static str> {
        if DocumentType::check(&self.kind).is_err() {
            return Err("invalid document type");
        }
        Ok(self)
    }
}

/// Serde also accepts positional arrays for structs. Every inventory and
/// capture row must name its fields explicitly.
pub(crate) fn object<'a, T: Deserialize<'a>>(
    raw: &'a str,
    invalid: &'static str,
) -> Result<T, &'static str> {
    if !raw.trim_start().starts_with('{') {
        return Err(invalid);
    }
    serde_json::from_str(raw).map_err(|error| json_reason(&error, invalid))
}

/// Keep the failure category. Serde's full error can quote source fields.
fn json_reason(error: &serde_json::Error, invalid: &'static str) -> &'static str {
    use serde_json::error::Category;
    match error.classify() {
        Category::Data => invalid,
        Category::Syntax => "invalid JSON syntax",
        Category::Eof => "incomplete JSON",
        Category::Io => "JSON input read failed",
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::KeyColumnBounds;

    use super::*;

    /// The import tool applies `DocumentType`'s rule, as every write path
    /// does: same verdict for each probe (whitespace is a type name).
    #[test]
    fn type_verdict_is_document_types() {
        let overlong = "t".repeat(KeyColumnBounds::MAX_TYPE_BYTES + 1);
        for kind in ["", " ", " post", "post", "a\0b", overlong.as_str()] {
            let body = serde_json::json!({"_id": "a", "_rev": "r1", "_type": kind});
            let accepted = Header::parse(&body).is_ok();
            assert_eq!(accepted, DocumentType::check(kind).is_ok(), "{kind:?}");
        }
    }
}
