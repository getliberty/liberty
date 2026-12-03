//! Request body DTOs for Comments v2 write endpoints.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

/// An endpoint inside a Portable Text block (`{_key, offset}`).
/// `offset` is a UTF-16 code-unit offset into the block's plain text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableTextPoint {
    /// Block `_key`.
    #[serde(rename = "_key")]
    pub key: String,
    /// UTF-16 character offset within the block's plain text.
    pub offset: i64,
}

/// Inline anchor input (`anchor: { type: "portable-text", start, end, fieldValue? }`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum CommentAnchorInput {
    /// Portable Text inline selection anchor.
    PortableText {
        /// Selection start point.
        start: PortableTextPoint,
        /// Selection end point.
        end: PortableTextPoint,
        /// Optional Portable Text blocks covering the anchor; resolved from
        /// the live target document when omitted.
        #[serde(
            rename = "fieldValue",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        field_value: Option<Vec<Value>>,
    },
}

/// Deprecated `range` input (`{ start, end }`), converted to a `portable-text` anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentRangeInput {
    /// Selection start point.
    pub start: PortableTextPoint,
    /// Selection end point.
    pub end: PortableTextPoint,
}

/// Three-state wire field distinguishing an omitted key (`Absent`), an explicit
/// JSON `null` (`Null`), and a present value (`Value(T)`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NullableField<T> {
    /// Key was omitted from the JSON object.
    #[default]
    Absent,
    /// Key was explicitly set to JSON `null`.
    Null,
    /// Key was set to a non-null value.
    Value(T),
}

impl<T: Serialize> Serialize for NullableField<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Absent | Self::Null => serializer.serialize_none(),
            Self::Value(v) => v.serialize(serializer),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for NullableField<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<T>::deserialize(deserializer).map(|opt| match opt {
            Some(v) => Self::Value(v),
            None => Self::Null,
        })
    }
}

/// Target payload on `POST /collaboration/comments` for top-level comments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentTargetInput {
    /// Exact target document id (published, draft, or version).
    pub document_id: String,
    /// Target document `_type`.
    pub document_type: String,
    /// Optional target document `_rev`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_revision_id: Option<String>,
    /// Optional field path (required for inline anchors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Optional inline anchor (`type: "portable-text"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<CommentAnchorInput>,
    /// Deprecated inline range (`Absent` vs `Null` vs `Value`).
    #[serde(default)]
    pub range: NullableField<CommentRangeInput>,
    /// Deprecated top-level `fieldValue` paired with `range`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_value: Option<Vec<Value>>,
}

/// Request body of `POST /v{v}/collaboration/comments`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentCreateRequest {
    /// Optional caller-supplied comment `_id`.
    #[serde(rename = "_id", default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Portable Text blocks forming the comment message.
    pub message: Vec<Value>,
    /// Optional arbitrary client metadata (`context`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Map<String, Value>>,
    /// Target document/field/anchor (required for top-level, forbidden for replies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<CommentTargetInput>,
    /// Optional thread id for top-level comments (forbidden for replies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// Parent comment id for replies (forbidden for top-level comments).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_comment_id: Option<String>,
}

/// Request body of `PATCH /v{v}/collaboration/comments/{id}`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentUpdateRequest {
    /// Replaces the comment message and stamps `lastEditedAt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Vec<Value>>,
    /// `"open"` or `"resolved"` (cascades to replies in one transaction).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// `Value(anchor)` re-anchors; `Null` clears selection & snapshot; `Absent` leaves unchanged.
    #[serde(default)]
    pub anchor: NullableField<CommentAnchorInput>,
    /// Deprecated `range` (`Null` clears selection; invalid when paired with `fieldValue`).
    #[serde(default)]
    pub range: NullableField<CommentRangeInput>,
    /// Deprecated top-level `fieldValue` paired with `range`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_value: Option<Vec<Value>>,
}

/// Request body of `POST /v{v}/collaboration/comments/{id}/reactions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentReactionRequest {
    /// Reaction emoji shortName (e.g. `":heart:"`).
    pub short_name: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn update_distinguishes_absent_anchor_from_explicit_null() {
        let absent: CommentUpdateRequest =
            serde_json::from_value(json!({"status": "open"})).unwrap();
        assert_eq!(absent.anchor, NullableField::Absent);

        let cleared: CommentUpdateRequest =
            serde_json::from_value(json!({"anchor": null})).unwrap();
        assert_eq!(cleared.anchor, NullableField::Null);

        let bad_legacy: CommentUpdateRequest = serde_json::from_value(
            json!({"range": null, "fieldValue": [{"_type": "block", "_key": "b1"}]}),
        )
        .unwrap();
        assert_eq!(bad_legacy.range, NullableField::Null);
        assert!(bad_legacy.field_value.is_some());
    }
}
