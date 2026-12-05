//! Strongly typed Comments v2 domain types and stored-document decoding.

use std::fmt;
use std::str::FromStr;

use liberty_core::DocumentId;
use liberty_value::Value;

use super::error::CommentError;

/// `_type` of every Comments v2 document in the collaboration store.
pub const COMMENT_TYPE: &str = "sanity.comment";

/// Start-of-selection marker inserted into `target.path.selection.value[].text`.
pub const SELECTION_START_MARKER: char = '\u{F000}';

/// End-of-selection marker inserted into `target.path.selection.value[].text`.
pub const SELECTION_END_MARKER: char = '\u{F001}';

/// Validated comment document id (`_id`), backed by [`DocumentId`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommentId(DocumentId);

impl CommentId {
    /// Returns the underlying [`DocumentId`].
    pub fn document_id(&self) -> &DocumentId {
        &self.0
    }
}

impl FromStr for CommentId {
    type Err = CommentError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let id: DocumentId = text.parse().map_err(|source| CommentError::InvalidId {
            field: "_id",
            source,
        })?;
        Ok(Self(id))
    }
}

impl fmt::Display for CommentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Lifecycle status of a comment thread (`"open"` or `"resolved"`).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    strum::Display,
    strum::IntoStaticStr,
    strum::VariantArray,
)]
#[strum(serialize_all = "lowercase")]
pub enum CommentStatus {
    /// Active thread.
    Open,
    /// Resolved thread.
    Resolved,
}

impl CommentStatus {
    /// Wire and stored string spelling.
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

impl FromStr for CommentStatus {
    type Err = CommentError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        <Self as strum::VariantArray>::VARIANTS
            .iter()
            .copied()
            .find(|status| status.as_str() == text)
            .ok_or_else(|| CommentError::InvalidStatus(text.to_owned()))
    }
}

/// One endpoint of a Portable Text inline selection (`_key` + UTF-16 offset).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorPoint {
    /// Block `_key`.
    pub key: String,
    /// UTF-16 code-unit offset within the block's plain text.
    pub offset: usize,
}

/// A Portable Text inline anchor before resolution.
#[derive(Debug, Clone)]
pub struct PortableTextAnchor {
    /// Selection start endpoint.
    pub start: AnchorPoint,
    /// Selection end endpoint.
    pub end: AnchorPoint,
    /// Optional caller-supplied Portable Text blocks covering the range.
    pub field_value: Option<Vec<Value>>,
}

/// Whether `PATCH` keeps, replaces, or clears an inline anchor.
#[derive(Debug, Clone)]
pub enum AnchorUpdate {
    /// Leave `target.path.selection` and `contentSnapshot` unchanged.
    Keep,
    /// Resolve and apply a new inline anchor.
    Set(PortableTextAnchor),
    /// Clear `target.path.selection` and `contentSnapshot`.
    Clear,
}

/// The resolved stored representation of a Portable Text inline anchor.
#[derive(Debug, Clone)]
pub struct ResolvedAnchor {
    /// `{ type: "text", value: [{ _key, text }, ...] }` with `\uF000`/`\uF001` markers.
    pub selection: Value,
    /// Selected block fragments with all nested `_ref` objects weakened (`_weak: true`).
    pub content_snapshot: Value,
}

/// Parsed view of a stored `sanity.comment` document read from the collaboration store.
#[derive(Debug, Clone)]
pub struct StoredComment {
    /// Comment `_id`.
    pub id: String,
    /// Current `_rev`.
    pub rev: String,
    /// Author user id (`_system.createdBy`).
    pub created_by: Option<String>,
    /// Parent comment id (present on replies only).
    pub parent_comment_id: Option<String>,
    /// Thread id shared across parent and replies.
    pub thread_id: Option<String>,
    /// Current status.
    pub status: CommentStatus,
    /// `target.document._ref` (`dataset:<project>.<dataset>:<publishedId>`).
    pub target_ref: String,
    /// `target.sourceDocumentId`.
    pub source_document_id: String,
    /// `target.path.field` when present.
    pub path_field: Option<String>,
    /// Stored `target` object (inherited verbatim by replies).
    pub target: Value,
    /// Stored `reactions` array.
    pub reactions: Vec<Value>,
}

impl StoredComment {
    /// Decodes a stored `sanity.comment` JSON [`Value`] with its known `id` and `rev`.
    pub fn from_value(id: String, rev: String, body: &Value) -> Result<Self, CommentError> {
        let malformed = |reason: &str| CommentError::MalformedStoredComment {
            id: id.clone(),
            reason: reason.to_owned(),
        };
        let created_by = body
            .get("_system")
            .and_then(|sys| opt_str(sys, "createdBy"));
        let parent_comment_id = opt_str(body, "parentCommentId");
        let thread_id = opt_str(body, "threadId");
        let status: CommentStatus = body
            .get("status")
            .and_then(Value::as_str)
            .ok_or_else(|| malformed("missing string status"))?
            .parse()?;
        let target = body
            .get("target")
            .cloned()
            .ok_or_else(|| malformed("missing target"))?;
        let (target_ref, source_document_id, path_field) =
            decode_target_fields(&target, &malformed)?;
        let reactions = decode_reactions(body, &malformed)?;
        Ok(Self {
            id,
            rev,
            created_by,
            parent_comment_id,
            thread_id,
            status,
            target_ref,
            source_document_id,
            path_field,
            target,
            reactions,
        })
    }

    /// Whether this comment targets a document within `resource_prefix`
    /// (`dataset:<project>.<dataset>:`). Used to enforce strict cross-project
    /// isolation on every single-comment lookup.
    pub fn belongs_to_resource(&self, resource_prefix: &str) -> bool {
        self.target_ref.starts_with(resource_prefix)
    }
}

fn opt_str(obj: &Value, field: &str) -> Option<String> {
    obj.get(field).and_then(Value::as_str).map(str::to_owned)
}

fn decode_target_fields(
    target: &Value,
    malformed: &impl Fn(&str) -> CommentError,
) -> Result<(String, String, Option<String>), CommentError> {
    let target_ref = target
        .get("document")
        .and_then(|doc| opt_str(doc, "_ref"))
        .ok_or_else(|| malformed("missing target.document._ref"))?;
    let source_document_id = opt_str(target, "sourceDocumentId")
        .ok_or_else(|| malformed("missing target.sourceDocumentId"))?;
    let path_field = target.get("path").and_then(|path| opt_str(path, "field"));
    Ok((target_ref, source_document_id, path_field))
}

fn decode_reactions(
    body: &Value,
    malformed: &impl Fn(&str) -> CommentError,
) -> Result<Vec<Value>, CommentError> {
    match body.get("reactions") {
        Some(Value::Array(items)) => Ok(items.iter().cloned().collect()),
        None => Ok(Vec::new()),
        Some(_) => Err(malformed("reactions is not an array")),
    }
}

/// Builds the global document reference (`dataset:<proj>.<ds>:<publishedId>`),
/// reducing draft or version `source_document_id` to its published base id.
pub fn target_document_ref(
    resource_prefix: &str,
    source_document_id: &str,
) -> Result<String, CommentError> {
    let parsed: DocumentId =
        source_document_id
            .parse()
            .map_err(|source| CommentError::InvalidId {
                field: "target.documentId",
                source,
            })?;
    Ok(format!("{resource_prefix}{}", parsed.base()))
}
