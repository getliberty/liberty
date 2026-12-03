//! URL parameters, opaque cursor codec and cursor-line DTO for
//! `GET /v{v}/data/export/{dataset}`.
//!
//! Only `types`, `nextCursor` and `tag` are accepted; any other query
//! parameter is refused as `httpUnknownQueryStringParameters`, and a repeated
//! parameter or malformed `nextCursor` is refused as `httpBadRequest`.

use std::collections::HashSet;
use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use liberty_core::DocumentId;
use serde::{Deserialize, Serialize};

use crate::data::param::ParamError;
use crate::data::param::scalar::{UnknownNames, once};

/// Version tag inside the base64url cursor payload so arbitrary strings
/// (e.g. `"x"` or a raw document id) are reliably rejected.
const CURSOR_PREFIX: &str = "v1:";

/// Maximum accepted encoded cursor length in bytes. A 128-byte [`DocumentId`]
/// plus [`CURSOR_PREFIX`] encodes to 175 base64url bytes; capping at 256
/// rejects oversized inputs before decoding.
const MAX_CURSOR_BYTES: usize = 256;

/// Validated opaque pagination cursor for `/data/export`, wrapping the last
/// emitted document's [`DocumentId`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExportCursor(DocumentId);

impl ExportCursor {
    /// Builds a cursor pointing at `id` (the next request resumes strictly
    /// after `id` in `COLLATE "C"` order).
    pub fn from_id(id: DocumentId) -> Self {
        Self(id)
    }

    /// The stored document id this cursor resumes after.
    pub fn id(&self) -> &DocumentId {
        &self.0
    }

    /// Consumes the cursor and returns its document id.
    pub fn into_id(self) -> DocumentId {
        self.0
    }

    /// Encodes this cursor as an opaque URL-safe base64 string (no padding).
    pub fn encode(&self) -> String {
        let payload = format!("{CURSOR_PREFIX}{}", self.0);
        URL_SAFE_NO_PAD.encode(payload.as_bytes())
    }

    /// Decodes and strictly validates an opaque cursor from `?nextCursor=<raw>`.
    ///
    /// Rejects empty strings, oversized inputs, non-canonical base64url,
    /// invalid UTF-8, unknown version tags, and invalid [`DocumentId`]s.
    pub fn decode(raw: &str) -> Result<Self, ExportParamError> {
        let invalid = || ExportParamError::InvalidCursor(raw.to_owned());
        if raw.is_empty() || raw.len() > MAX_CURSOR_BYTES {
            return Err(invalid());
        }
        let Ok(bytes) = URL_SAFE_NO_PAD.decode(raw.as_bytes()) else {
            return Err(invalid());
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Err(invalid());
        };
        let Some(id_text) = text.strip_prefix(CURSOR_PREFIX) else {
            return Err(invalid());
        };
        let Ok(id) = id_text.parse::<DocumentId>() else {
            return Err(invalid());
        };
        Ok(Self(id))
    }
}

/// Whether `/data/export` streams the whole dataset or runs in cursor mode.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ExportMode {
    /// Standard full stream (`nextCursor` parameter absent).
    #[default]
    Full,
    /// Cursor-paginated mode (`nextCursor` parameter present): `None` starts
    /// at the beginning (`?nextCursor=`); `Some(cursor)` resumes strictly
    /// after `cursor`.
    Cursor(Option<ExportCursor>),
}

/// Parsed URL parameters of `GET /v{v}/data/export/{dataset}`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExportParams {
    /// Exact `_type` names to include (`None` = all types). Deduplicated in
    /// request order with empty comma segments ignored.
    pub types: Option<Vec<String>>,
    /// Full streaming or cursor-paginated mode.
    pub mode: ExportMode,
    /// Optional request tag (accepted and ignored semantically).
    pub tag: Option<String>,
}

/// Trailing NDJSON line emitted when cursor mode ends with more documents
/// remaining: `{"nextCursor":"…"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportCursorLine {
    /// Opaque cursor resuming strictly after the last emitted document.
    pub next_cursor: String,
}

/// Why a `/data/export` query string was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportParamError {
    /// An unknown or repeated parameter, refused by the data endpoints'
    /// shared parsing (`liberty-api` answers a repeat on export as
    /// `httpBadRequest`).
    Param(ParamError),
    /// `nextCursor` is malformed, oversized, or does not decode to a valid
    /// document id (`httpBadRequest`).
    InvalidCursor(String),
}

impl From<ParamError> for ExportParamError {
    fn from(error: ParamError) -> Self {
        Self::Param(error)
    }
}

impl fmt::Display for ExportParamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Param(error) => error.fmt(f),
            Self::InvalidCursor(value) => write!(f, "invalid cursor value \"{value}\"."),
        }
    }
}

impl std::error::Error for ExportParamError {}

impl ExportParams {
    /// Parses the URL query string's `(name, value)` pairs strictly.
    pub fn parse(pairs: &[(String, String)]) -> Result<Self, ExportParamError> {
        let mut types_raw: Option<&str> = None;
        let mut cursor_raw: Option<&str> = None;
        let mut tag: Option<String> = None;
        let mut unknown = UnknownNames::default();

        for (name, value) in pairs {
            match name.as_str() {
                "types" => once(&mut types_raw, "types", value.as_str())?,
                "nextCursor" => once(&mut cursor_raw, "nextCursor", value.as_str())?,
                "tag" => once(&mut tag, "tag", value.clone())?,
                _ => unknown.push(name),
            }
        }
        unknown.refuse()?;

        let types = types_raw.and_then(parse_types);
        let mode = match cursor_raw {
            None => ExportMode::Full,
            Some("") => ExportMode::Cursor(None),
            Some(raw) => ExportMode::Cursor(Some(ExportCursor::decode(raw)?)),
        };

        Ok(Self { types, mode, tag })
    }
}

/// Splits comma-separated `_type` names, dropping empty segments and
/// deduplicating in first-seen order (`None` when empty = all types).
fn parse_types(raw: &str) -> Option<Vec<String>> {
    let mut seen = HashSet::new();
    let types: Vec<String> = raw
        .split(',')
        .filter(|segment| !segment.is_empty() && seen.insert(*segment))
        .map(str::to_owned)
        .collect();
    (!types.is_empty()).then_some(types)
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use liberty_core::DocumentId;
    use serde_json::json;

    use super::{ExportCursor, ExportCursorLine, ExportMode, ExportParamError, ExportParams};
    use crate::data::param::ParamError;

    fn parse(list: &[(&str, &str)]) -> Result<ExportParams, ExportParamError> {
        let pairs: Vec<_> = list
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        ExportParams::parse(&pairs)
    }

    #[test]
    fn parses_empty_types_tag_and_cursor_modes() {
        assert_eq!(parse(&[]), Ok(ExportParams::default()));

        let parsed = parse(&[
            ("types", "article,,author,article"),
            ("nextCursor", ""),
            ("tag", "cli.export"),
        ])
        .unwrap();
        assert_eq!(
            parsed,
            ExportParams {
                types: Some(vec!["article".into(), "author".into()]),
                mode: ExportMode::Cursor(None),
                tag: Some("cli.export".into()),
            }
        );

        let empty_types = parse(&[("types", "")]).unwrap();
        assert_eq!(empty_types.types, None);
        let commas_only = parse(&[("types", ",,")]).unwrap();
        assert_eq!(commas_only.types, None);
    }

    #[test]
    fn cursor_round_trips_every_document_id_variant() {
        let max_len_id = "a".repeat(128);
        for raw_id in [
            "article-1",
            "drafts.article-1",
            "versions.r1.article-1",
            "_.releases.r1",
            "_.groups.administrator",
            "a_b-c.d",
            max_len_id.as_str(),
        ] {
            let id: DocumentId = raw_id.parse().unwrap();
            let cursor = ExportCursor::from_id(id.clone());
            let encoded = cursor.encode();
            let decoded = ExportCursor::decode(&encoded).unwrap();
            assert_eq!(decoded.id(), &id);

            let parsed = parse(&[("nextCursor", &encoded)]).unwrap();
            assert_eq!(parsed.mode, ExportMode::Cursor(Some(cursor)));
        }
    }

    #[test]
    fn rejects_invalid_and_oversized_cursors() {
        let wrong_version = URL_SAFE_NO_PAD.encode(b"v2:article-1");
        let bad_doc_id = URL_SAFE_NO_PAD.encode(b"v1:bad id!");
        let invalid_utf8 = URL_SAFE_NO_PAD.encode([0xff, 0xfe, 0xfd]);
        let padded = STANDARD.encode(b"v1:a");
        let oversized = "A".repeat(257);

        for bad in [
            "x",
            "article-1",
            wrong_version.as_str(),
            bad_doc_id.as_str(),
            invalid_utf8.as_str(),
            padded.as_str(),
            oversized.as_str(),
        ] {
            let err = ExportCursor::decode(bad).unwrap_err();
            assert_eq!(err, ExportParamError::InvalidCursor(bad.to_owned()));
            assert_eq!(err.to_string(), format!("invalid cursor value \"{bad}\"."));
        }
    }

    #[test]
    fn rejects_unknown_and_repeated_parameters() {
        assert_eq!(
            parse(&[("drafts", "true"), ("tag", "t"), ("foo", "1")]),
            Err(ExportParamError::Param(ParamError::Unknown(vec![
                "drafts".into(),
                "foo".into()
            ])))
        );
        for name in ["types", "nextCursor", "tag"] {
            assert_eq!(
                parse(&[(name, "a"), (name, "b")]),
                Err(ExportParamError::Param(ParamError::Repeated { name }))
            );
        }
    }

    #[test]
    fn cursor_line_serializes_with_camel_case() {
        let line = ExportCursorLine {
            next_cursor: "djE6YXJ0LTE".into(),
        };
        assert_eq!(
            serde_json::to_value(&line).unwrap(),
            json!({"nextCursor": "djE6YXJ0LTE"})
        );
    }
}
