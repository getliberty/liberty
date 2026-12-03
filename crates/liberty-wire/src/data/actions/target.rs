//! The actions that name a draft or version under `draftId` or `versionId`
//! (OQ-8): `edit`, `publish`, `unpublish`, `discard`. The two spellings are
//! separate optional fields; [`target_id`] is the one decode step that
//! accepts exactly one of them. A body with neither is refused when it is
//! parsed, as a missing `draftId` was before the spellings were separate.
//!
//! Each action deserializes through a private twin (`EditFields`, …) and
//! `try_from`: the standard serde way to keep `deny_unknown_fields` and
//! serde's own texts (`flatten` cannot be combined with
//! `deny_unknown_fields`). The cost: every field is declared twice, kept in
//! step by hand, only to keep a text that is not hosted (serde's `missing
//! field`). Once the hosted neither-id text is recorded (audit row
//! `wire/neither-target-id-text`), the twins collapse into plain `Option`
//! fields with `#[serde(default)]`.

use std::fmt;

use liberty_core::{DocumentId, Rev};
use serde::{Deserialize, Serialize};

/// Why the target of an action is not named by exactly one of `draftId` and
/// `versionId`; the `Display` text is the hosted description after
/// "action index N: " (oracle `document-actions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetIdError {
    /// Both were sent, even when equal.
    Both,
    /// Neither was sent: the text serde gave when `draftId` was required,
    /// [`Missing`]'s for the first required field (parsing already refuses
    /// it; no oracle case records a hosted text).
    Neither,
}

impl fmt::Display for TargetIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Both => f.write_str("only one of \"versionId\" and \"draftId\" can be set"),
            Self::Neither => Missing(FIRST_REQUIRED).fmt(f),
        }
    }
}

impl std::error::Error for TargetIdError {}

/// The target id an action names under `draftId` or `versionId`: exactly
/// one of them.
pub fn target_id(
    draft_id: Option<DocumentId>,
    version_id: Option<DocumentId>,
) -> Result<DocumentId, TargetIdError> {
    match (draft_id, version_id) {
        (Some(_), Some(_)) => Err(TargetIdError::Both),
        (Some(id), None) | (None, Some(id)) => Ok(id),
        (None, None) => Err(TargetIdError::Neither),
    }
}

/// A field that was sent: `None` only when it is absent (a `null` is the
/// field's own type error, as for a required field).
#[derive(Debug)]
struct Sent<T>(Option<T>);

impl<T> Default for Sent<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Sent<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        T::deserialize(d).map(|value| Self(Some(value)))
    }
}

/// The field a twin found absent: serde's text for a missing required
/// field, which the actions' bodies answered before the target ids were
/// separate fields.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Missing(&'static str);

/// The first required field of these actions: what a body naming neither
/// target spelling is missing.
const FIRST_REQUIRED: &str = "draftId";

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "missing field `{}`", self.0)
    }
}

/// `value`, or the missing `field`.
fn required<T>(value: Sent<T>, field: &'static str) -> Result<T, Missing> {
    value.0.ok_or(Missing(field))
}

/// The two target spellings, at least one sent: absent both is the
/// missing `draftId`, the first required field of these actions.
fn targets(
    draft: Sent<DocumentId>,
    version: Sent<DocumentId>,
) -> Result<(Option<DocumentId>, Option<DocumentId>), Missing> {
    if draft.0.is_none() && version.0.is_none() {
        return Err(Missing(FIRST_REQUIRED));
    }
    Ok((draft.0, version.0))
}

/// `sanity.action.document.edit`: patch the draft or version, copying it
/// from the published document first when it is missing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "EditFields<P>")]
#[serde(bound(deserialize = "P: Deserialize<'de>"))]
pub struct EditAction<P> {
    /// The draft or `versions.*` id to patch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_id: Option<DocumentId>,
    /// The other spelling of `draft_id`; never both ([`target_id`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_id: Option<DocumentId>,
    /// The published id of the group.
    pub published_id: DocumentId,
    /// The patch, without `id`.
    pub patch: P,
}

#[derive(Deserialize)]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    bound(deserialize = "P: Deserialize<'de>")
)]
struct EditFields<P> {
    #[serde(default)]
    draft_id: Sent<DocumentId>,
    #[serde(default)]
    version_id: Sent<DocumentId>,
    #[serde(default)]
    published_id: Sent<DocumentId>,
    #[serde(default)]
    patch: Sent<P>,
}

impl<P> TryFrom<EditFields<P>> for EditAction<P> {
    type Error = Missing;

    fn try_from(f: EditFields<P>) -> Result<Self, Missing> {
        let (draft_id, version_id) = targets(f.draft_id, f.version_id)?;
        Ok(Self {
            draft_id,
            version_id,
            published_id: required(f.published_id, "publishedId")?,
            patch: required(f.patch, "patch")?,
        })
    }
}

/// `sanity.action.document.publish`: replace the published document with
/// the draft or version and delete that.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "PublishFields")]
pub struct PublishAction {
    /// The draft or `versions.*` id to publish.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_id: Option<DocumentId>,
    /// The other spelling of `draft_id`; never both ([`target_id`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_id: Option<DocumentId>,
    /// The published id.
    pub published_id: DocumentId,
    /// The draft's expected `_rev`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub if_draft_revision_id: Option<Rev>,
    /// The published document's expected `_rev` (Studio always sends it
    /// when one exists).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub if_published_revision_id: Option<Rev>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[expect(clippy::struct_field_names, reason = "the wire's field names")]
struct PublishFields {
    #[serde(default)]
    draft_id: Sent<DocumentId>,
    #[serde(default)]
    version_id: Sent<DocumentId>,
    #[serde(default)]
    published_id: Sent<DocumentId>,
    #[serde(default, alias = "ifVersionRevisionId")]
    if_draft_revision_id: Option<Rev>,
    #[serde(default)]
    if_published_revision_id: Option<Rev>,
}

impl TryFrom<PublishFields> for PublishAction {
    type Error = Missing;

    fn try_from(f: PublishFields) -> Result<Self, Missing> {
        let (draft_id, version_id) = targets(f.draft_id, f.version_id)?;
        Ok(Self {
            draft_id,
            version_id,
            published_id: required(f.published_id, "publishedId")?,
            if_draft_revision_id: f.if_draft_revision_id,
            if_published_revision_id: f.if_published_revision_id,
        })
    }
}

/// `sanity.action.document.unpublish`: delete the published document,
/// creating the draft from it when none exists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "UnpublishFields")]
pub struct UnpublishAction {
    /// The draft id to keep or create.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_id: Option<DocumentId>,
    /// The other spelling of `draft_id`; never both ([`target_id`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_id: Option<DocumentId>,
    /// The published id.
    pub published_id: DocumentId,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[expect(clippy::struct_field_names, reason = "the wire's field names")]
struct UnpublishFields {
    #[serde(default)]
    draft_id: Sent<DocumentId>,
    #[serde(default)]
    version_id: Sent<DocumentId>,
    #[serde(default)]
    published_id: Sent<DocumentId>,
}

impl TryFrom<UnpublishFields> for UnpublishAction {
    type Error = Missing;

    fn try_from(f: UnpublishFields) -> Result<Self, Missing> {
        let (draft_id, version_id) = targets(f.draft_id, f.version_id)?;
        Ok(Self {
            draft_id,
            version_id,
            published_id: required(f.published_id, "publishedId")?,
        })
    }
}

/// `sanity.action.document.discard` (deprecated): delete the draft.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "DiscardFields")]
pub struct DiscardAction {
    /// The draft (or, from 2025-02-19, `versions.*`) id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_id: Option<DocumentId>,
    /// The other spelling of `draft_id`; never both ([`target_id`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_id: Option<DocumentId>,
    /// Also drop history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purge: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DiscardFields {
    #[serde(default)]
    draft_id: Sent<DocumentId>,
    #[serde(default)]
    version_id: Sent<DocumentId>,
    #[serde(default)]
    purge: Option<bool>,
}

impl TryFrom<DiscardFields> for DiscardAction {
    type Error = Missing;

    fn try_from(f: DiscardFields) -> Result<Self, Missing> {
        let (draft_id, version_id) = targets(f.draft_id, f.version_id)?;
        Ok(Self {
            draft_id,
            version_id,
            purge: f.purge,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn id(text: &str) -> DocumentId {
        text.parse().unwrap()
    }

    /// Oracle `document-actions`: both spellings are refused, equal or not.
    #[test]
    fn exactly_one_target_id_is_accepted() {
        let (draft, version) = (id("drafts.a"), id("versions.r.a"));
        assert_eq!(target_id(Some(draft.clone()), None), Ok(draft.clone()));
        assert_eq!(target_id(None, Some(version.clone())), Ok(version.clone()));
        let equal = target_id(Some(draft.clone()), Some(draft.clone()));
        assert_eq!(equal, Err(TargetIdError::Both));
        assert_eq!(
            target_id(Some(draft), Some(version)),
            Err(TargetIdError::Both)
        );
        assert_eq!(
            TargetIdError::Both.to_string(),
            "only one of \"versionId\" and \"draftId\" can be set"
        );
    }

    /// A body shaped wrongly is refused with the text serde gave when
    /// `draftId` was a required field (declaration order: `draftId`,
    /// `publishedId`, `patch`), through the whole request as the API parses it.
    #[test]
    fn refused_bodies_keep_serde_texts() {
        let refused = |action: serde_json::Value| {
            let mut body = json!({"actionType": "sanity.action.document.edit"});
            body.as_object_mut()
                .unwrap()
                .extend(action.as_object().unwrap().clone());
            serde_json::from_value::<crate::actions::Action>(body)
                .unwrap_err()
                .to_string()
        };
        // Neither id, no `publishedId`: the id comes first.
        assert_eq!(refused(json!({})), "missing field `draftId`");
        assert_eq!(refused(json!({"patch": {}})), "missing field `draftId`");
        // Neither id, `publishedId` present.
        assert_eq!(
            refused(json!({"publishedId": "a", "patch": {}})),
            "missing field `draftId`"
        );
        // An id, then the next required fields in order.
        assert_eq!(
            refused(json!({"draftId": "drafts.a"})),
            "missing field `publishedId`"
        );
        assert_eq!(
            refused(json!({"versionId": "drafts.a", "publishedId": "a"})),
            "missing field `patch`"
        );
        // Wrong types are the field's own error (a `null` is not "missing").
        assert!(
            refused(json!({"draftId": 1, "publishedId": "a", "patch": {}}))
                .starts_with("invalid type: integer `1`")
        );
        assert!(
            refused(json!({"draftId": null, "publishedId": "a", "patch": {}}))
                .starts_with("invalid type: null")
        );
        // Unknown fields.
        assert!(
            refused(json!({"draftId": "drafts.a", "publishedId": "a", "patch": {}, "x": 1}))
                .starts_with("unknown field `x`")
        );
    }
}
