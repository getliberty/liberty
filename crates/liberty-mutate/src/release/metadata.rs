//! Release document construction, import normalization, and patch helpers
//! (`release.create`, `release.edit`, `release.import`).

use liberty_core::{DocumentId, ReleaseId, ReleaseState, Rev, Timestamp};
use liberty_value::{Object, Str, Value};

use super::error::ReleaseError;
use super::model::{ReleaseIfExists, ReleasePlan, ScheduleChange};
use super::state::parse_import_state;
use crate::ops::Operation;
use crate::path::Expr;
use crate::{
    CompiledPatch, Document, InvalidDocument, Mutation, NewDocument, Patch, PatchOp, PathMap,
    Semantics, Target,
};

/// The `_type` of every content release document (`_.releases.<id>`).
pub(crate) const RELEASE_DOC_TYPE: &str = "system.release";

/// The top-level attribute `release.edit` patches are confined to.
const METADATA_ROOT: &str = "metadata";

/// Default metadata written when `release.create` omits `metadata`: `{"releaseType": "undecided"}`.
pub(crate) fn default_metadata() -> Value {
    let mut obj = Object::builder();
    obj.insert("releaseType", Value::from("undecided"));
    Value::Object(obj.build())
}

/// Validates that a supplied `metadata` value is a JSON object. O(1).
pub(crate) fn validate_metadata_value(value: &Value) -> Result<(), ReleaseError> {
    if value.as_object().is_some() {
        Ok(())
    } else {
        Err(ReleaseError::InvalidData {
            message: "release `metadata` must be an object".to_owned(),
        })
    }
}

/// Validates that every operation step in `patch` targets `metadata` or a path
/// strictly below `metadata` across all patch operation kinds (`set`,
/// `setIfMissing`, `unset`, `inc`, `dec`, `insert`, `diffMatchPatch`).
///
/// Inspects the parsed mutator path AST so string-prefix tricks (`metadata2`),
/// unions (`[metadata, state]`), recursive descent (`..metadata`), and root
/// aliases (`@`) are all rejected. Operations targeting the `metadata` root
/// itself may only `set` or `setIfMissing` a JSON object, never unset or
/// overwrite it with a non-object. O(steps + root union breadth).
pub(crate) fn validate_metadata_patch(patch: &CompiledPatch) -> Result<(), ReleaseError> {
    for step in patch.steps(Semantics::ContentLake) {
        let target = if step.path.trailing().is_some() {
            MetadataTarget::Outside
        } else {
            classify_metadata_expr(step.path.expr())
        };
        match target {
            MetadataTarget::Outside => {
                return Err(ReleaseError::InvalidMetadataPath {
                    path: step.path.source().to_owned(),
                });
            }
            MetadataTarget::Nested => {}
            MetadataTarget::Root => match &step.operation {
                Operation::Set(value) | Operation::SetIfMissing(value) => {
                    validate_metadata_value(value)?;
                }
                Operation::Unset
                | Operation::Insert(_, _)
                | Operation::Inc(_)
                | Operation::DiffMatchPatch(_) => {
                    return Err(ReleaseError::InvalidMetadataPath {
                        path: step.path.source().to_owned(),
                    });
                }
            },
        }
    }
    Ok(())
}

/// Builds the initial `system.release` document for `release.create`. O(size of metadata).
pub(crate) fn build_created_release_doc(
    release: &ReleaseId,
    doc_id: &DocumentId,
    metadata: Option<&Value>,
) -> Result<NewDocument, ReleaseError> {
    let meta = match metadata {
        Some(value) => {
            validate_metadata_value(value)?;
            value.clone()
        }
        None => default_metadata(),
    };
    let mut obj = Object::builder();
    obj.insert("_id", Value::from(doc_id.to_string()));
    obj.insert("_type", Value::from(RELEASE_DOC_TYPE));
    obj.insert("name", Value::from(release.as_str()));
    obj.insert("state", Value::from(ReleaseState::Active.as_str()));
    obj.insert("metadata", meta);
    Ok(NewDocument::new(Value::Object(obj.build()))?)
}

/// Plans `release.import` for `document` according to `if_exists`. O(size of `document`).
pub(crate) fn plan_import(
    release: &ReleaseId,
    doc_id: &DocumentId,
    document: &Value,
    if_exists: ReleaseIfExists,
    existing_state: Option<ReleaseState>,
) -> Result<ReleasePlan, ReleaseError> {
    let (doc, target_state, publish_at) = prepare_import_document(release, doc_id, document)?;
    let (mutations, state, schedule) = match (existing_state, if_exists) {
        (Some(_), ReleaseIfExists::Fail) => {
            return Err(ReleaseError::AlreadyExists {
                release: release.clone(),
            });
        }
        (Some(existing), ReleaseIfExists::Ignore) => (Vec::new(), existing, ScheduleChange::Keep),
        (Some(existing), ReleaseIfExists::Replace) => {
            let schedule = match (existing, publish_at) {
                (_, Some(ts)) => ScheduleChange::Set(ts),
                (ReleaseState::Scheduled, None) => ScheduleChange::Clear,
                (_, None) => ScheduleChange::Keep,
            };
            (vec![Mutation::CreateOrReplace(doc)], target_state, schedule)
        }
        (None, _) => {
            let schedule = publish_at.map_or(ScheduleChange::Keep, ScheduleChange::Set);
            (
                vec![Mutation::Create(NewDocument::from(doc))],
                target_state,
                schedule,
            )
        }
    };
    Ok(ReleasePlan {
        mutations,
        state,
        schedule,
        needs_history: Vec::new(),
    })
}

/// Validates and normalizes an imported `system.release` document body,
/// returning the checked [`Document`], its target [`ReleaseState`], and its
/// `publishAt` [`Timestamp`] when `state == Scheduled`. O(size of `document`).
fn prepare_import_document(
    release: &ReleaseId,
    doc_id: &DocumentId,
    document: &Value,
) -> Result<(Document, ReleaseState, Option<Timestamp>), ReleaseError> {
    let Some(object) = document.as_object() else {
        return Err(ReleaseError::InvalidDocument(InvalidDocument::NotAnObject));
    };
    let expected_id = doc_id.to_string();
    let required_strings = [
        ("_id", expected_id.as_str()),
        ("_type", RELEASE_DOC_TYPE),
        ("name", release.as_str()),
    ];
    for (key, expected) in required_strings {
        check_optional_str(object, key, expected)?;
    }

    let state = parse_import_state(object)?;
    if let Some(meta) = object.get("metadata") {
        validate_metadata_value(meta)?;
    }
    let publish_at = parse_import_publish_at(object, state)?;

    let mut built = Object::builder();
    for (k, v) in object.iter() {
        built.insert(k.clone(), v.clone());
    }
    for (key, expected) in required_strings {
        if object.get(key).is_none() {
            built.insert(key, Value::from(expected));
        }
    }
    if object.get("metadata").is_none() {
        built.insert("metadata", default_metadata());
    }
    let doc = Document::from_client(Value::Object(built.build()))?;
    Ok((doc, state, publish_at))
}

/// Compiles a server-generated `set`/`unset` patch against `_.releases.<id>`.
pub(crate) fn build_release_patch(
    id: DocumentId,
    if_revision_id: Option<Rev>,
    set: Vec<(Str, Value)>,
    unset: Vec<String>,
) -> Result<Mutation, ReleaseError> {
    let mut ops = Vec::with_capacity(2);
    if !set.is_empty() {
        ops.push(PatchOp::Set(PathMap(set)));
    }
    if !unset.is_empty() {
        ops.push(PatchOp::Unset(unset));
    }
    let compiled = Patch {
        target: Target::Id(id),
        if_revision_id,
        ops,
    }
    .into_compiled()
    .map_err(|err| ReleaseError::InvalidData {
        message: format!("failed to compile release patch: {err}"),
    })?;
    Ok(Mutation::Patch(compiled))
}

fn parse_import_publish_at(
    object: &Object,
    state: ReleaseState,
) -> Result<Option<Timestamp>, ReleaseError> {
    if state != ReleaseState::Scheduled {
        return Ok(None);
    }
    let Some(text) = object.get("publishAt").and_then(Value::as_str) else {
        return Err(ReleaseError::InvalidData {
            message: "imported scheduled release must have a string `publishAt`".to_owned(),
        });
    };
    let ts: Timestamp = text.parse().map_err(|err| ReleaseError::InvalidData {
        message: format!("imported release has invalid `publishAt`: {err}"),
    })?;
    Ok(Some(ts))
}

fn check_optional_str(object: &Object, key: &str, expected: &str) -> Result<(), ReleaseError> {
    if let Some(value) = object.get(key)
        && value.as_str() != Some(expected)
    {
        return Err(ReleaseError::InvalidData {
            message: format!("imported release `{key}` must be {expected:?}"),
        });
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MetadataTarget {
    Outside,
    Nested,
    Root,
}

/// Classifies where `expr` points relative to the top-level `metadata` field
/// in a single AST pass.
fn classify_metadata_expr(expr: &Expr) -> MetadataTarget {
    match expr {
        Expr::Attribute(name) if name.as_str() == METADATA_ROOT => MetadataTarget::Root,
        Expr::Path(nodes) => match nodes.first().map(classify_metadata_expr) {
            None | Some(MetadataTarget::Outside) => MetadataTarget::Outside,
            Some(kind) if nodes.len() == 1 => kind,
            Some(_) => MetadataTarget::Nested,
        },
        Expr::Union(nodes) if !nodes.is_empty() => {
            let mut result = MetadataTarget::Nested;
            for node in nodes {
                match classify_metadata_expr(node) {
                    MetadataTarget::Outside => return MetadataTarget::Outside,
                    MetadataTarget::Root => result = MetadataTarget::Root,
                    MetadataTarget::Nested => {}
                }
            }
            result
        }
        _ => MetadataTarget::Outside,
    }
}
