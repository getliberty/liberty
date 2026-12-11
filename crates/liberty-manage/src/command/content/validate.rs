//! Shared pure validation helpers for Content MCP document commands.

use liberty_core::{DocumentId, DocumentVariant};
use liberty_mutate::PatchOpKind;
use liberty_mutate::path::{Path, is_mutable_document_expr};
use liberty_wire::actions::target_id;
use serde_json::{Map, Value};

use crate::audit::Fields;
use crate::error::ValidationError;

pub(super) fn require_published(
    id: &DocumentId,
    field: &'static str,
) -> Result<(), ValidationError> {
    if *id.variant() != DocumentVariant::Published {
        return Err(ValidationError::Field {
            field,
            reason: "must be a published document id (no `drafts.` or `versions.` prefix)"
                .to_owned(),
        });
    }
    Ok(())
}

pub(super) fn require_unpublished(
    id: &DocumentId,
    field: &'static str,
) -> Result<(), ValidationError> {
    if *id.variant() == DocumentVariant::Published {
        return Err(ValidationError::Field {
            field,
            reason: "must be a draft (`drafts.<id>`) or release version (`versions.<rel>.<id>`) id"
                .to_owned(),
        });
    }
    Ok(())
}

pub(super) fn checked_target(
    draft_id: Option<&DocumentId>,
    version_id: Option<&DocumentId>,
) -> Result<DocumentId, ValidationError> {
    let target = target_id(draft_id.cloned(), version_id.cloned()).map_err(|error| {
        ValidationError::Field {
            field: "draftId",
            reason: error.to_string(),
        }
    })?;
    require_unpublished(&target, "draftId")?;
    Ok(target)
}

pub(super) fn validate_published_and_target(
    published_id: &DocumentId,
    draft_id: Option<&DocumentId>,
    version_id: Option<&DocumentId>,
) -> Result<(), ValidationError> {
    require_published(published_id, "publishedId")?;
    checked_target(draft_id, version_id).map(drop)
}

pub(super) fn checked_unpublished_doc_id(
    doc: &Map<String, Value>,
    field: &'static str,
) -> Result<DocumentId, ValidationError> {
    let raw = doc
        .get("_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ValidationError::Field {
            field,
            reason: "document must contain a string `_id`".to_owned(),
        })?;
    let id: DocumentId = raw.parse().map_err(|error| ValidationError::Field {
        field,
        reason: format!("invalid `_id`: {error}"),
    })?;
    require_unpublished(&id, field)?;
    let has_type = doc
        .get("_type")
        .and_then(Value::as_str)
        .is_some_and(|t| !t.trim().is_empty());
    if !has_type {
        return Err(ValidationError::Field {
            field,
            reason: "document must contain a non-empty string `_type`".to_owned(),
        });
    }
    if doc.contains_key("_system") {
        return Err(ValidationError::Field {
            field,
            reason: "client-supplied `_system` field is not permitted".to_owned(),
        });
    }
    Ok(id)
}

fn patch_err(reason: impl Into<String>) -> ValidationError {
    ValidationError::Field {
        field: "patch",
        reason: reason.into(),
    }
}

fn check_patch_path(raw: &str) -> Result<(), ValidationError> {
    let parsed =
        Path::parse(raw).map_err(|err| patch_err(format!("invalid patch path `{raw}`: {err}")))?;
    if parsed.trailing().is_some() {
        return Err(patch_err(format!(
            "invalid patch path `{raw}`: unexpected trailing input"
        )));
    }
    if !is_mutable_document_expr(parsed.expr()) {
        return Err(patch_err(format!(
            "patch path `{raw}` cannot target `_system`, `_id`, or a root wildcard"
        )));
    }
    Ok(())
}

fn check_insert_paths(value: &Value) -> Result<(), ValidationError> {
    let obj = value
        .as_object()
        .ok_or_else(|| patch_err("`insert` must be an object"))?;
    let mut found_anchor = false;
    for anchor in ["before", "after", "replace"] {
        if let Some(raw) = obj.get(anchor) {
            let path = raw
                .as_str()
                .ok_or_else(|| patch_err(format!("`insert.{anchor}` must be a string path")))?;
            check_patch_path(path)?;
            found_anchor = true;
        }
    }
    if !found_anchor {
        return Err(patch_err(
            "`insert` must specify `before`, `after`, or `replace`",
        ));
    }
    Ok(())
}

pub(super) fn check_document_patch(patch: &Map<String, Value>) -> Result<(), ValidationError> {
    let mut has_op = false;
    for (key, value) in patch {
        match PatchOpKind::from_key(key) {
            Some(
                PatchOpKind::Set
                | PatchOpKind::SetIfMissing
                | PatchOpKind::Inc
                | PatchOpKind::Dec
                | PatchOpKind::DiffMatchPatch,
            ) => {
                let entries = value
                    .as_object()
                    .ok_or_else(|| patch_err(format!("`{key}` must be an object keyed by path")))?;
                for path in entries.keys() {
                    check_patch_path(path)?;
                }
                has_op = true;
            }
            Some(PatchOpKind::Unset) => {
                let paths = value
                    .as_array()
                    .ok_or_else(|| patch_err("`unset` must be an array of paths"))?;
                for item in paths {
                    let path = item
                        .as_str()
                        .ok_or_else(|| patch_err("`unset` entries must be string paths"))?;
                    check_patch_path(path)?;
                }
                has_op = true;
            }
            Some(PatchOpKind::Insert) => {
                check_insert_paths(value)?;
                has_op = true;
            }
            None if key == "ifRevisionID" => {
                if !value.is_string() {
                    return Err(patch_err("`ifRevisionID` must be a string"));
                }
            }
            None => return Err(patch_err(format!("unknown patch operation `{key}`"))),
        }
    }
    if !has_op {
        return Err(patch_err("must contain at least one patch operation"));
    }
    Ok(())
}

pub(super) fn doc_fields(id: &DocumentId) -> Fields {
    Fields::new().with("documentId", id)
}
