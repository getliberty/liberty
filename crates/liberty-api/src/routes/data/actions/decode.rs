//! The wire actions (`liberty_wire::Action`) as
//! `liberty_mutate::Action`s: documents checked as a client's
//! (`Document::from_client`), patches decoded (`ActionPatch::decode`), the
//! two forms of `version.create` told apart. A failure is the client's
//! 400 `httpBadRequest` "action index N: …". O(size of the actions).

use liberty_core::{ApiVersion, Policy};
use liberty_mutate::{
    Action, ActionPatch, DeleteHistory, Document, IfExists, InvalidDocument,
    MutationDecodeErrorKind, ReleaseAction, VariantAction, VersionAction, VersionCreate,
};
use liberty_value::Value;
use liberty_wire::actions::{
    Action as Wire, CreateAction, EditAction, IfExists as WireIfExists, PublishAction,
    TargetIdError, VersionCreateAction, target_id,
};

use super::release::{self, ReleaseDecodeError};
use super::spelling::{Spellings, target_field};
use super::variant::{self, VariantDecodeError};
use crate::error::ApiError;
use crate::routes::data::commit::invalid_action;

/// Why one wire action cannot be decoded.
#[derive(Debug, thiserror::Error)]
enum DecodeError {
    #[error(transparent)]
    Patch(#[from] MutationDecodeErrorKind),
    #[error(transparent)]
    Document(#[from] InvalidDocument),
    #[error("{0}")]
    TargetId(#[from] TargetIdError),
    #[error("version.create needs either `document`, or `baseId` and `versionId`")]
    VersionCreateForm,
    #[error(transparent)]
    Release(#[from] ReleaseDecodeError),
    #[error(transparent)]
    Variant(#[from] VariantDecodeError),
}

enum DecodedOne {
    Document(Action),
    Release(ReleaseAction),
    Variant(VariantAction),
}

/// What a request's actions are.
pub(super) enum Decoded {
    /// Document and version actions, in request order, and the field each
    /// named its target by.
    Document(Vec<Action>, Spellings),
    /// Content release actions, in request order.
    Release(Vec<ReleaseAction>),
    /// Content variant actions, in request order (v ≥ 2025-08-18).
    Variant(Vec<VariantAction>),
}

/// Decodes `actions`, sent at API `version`. Document and release actions
/// may not be mixed (400), and before `Policy::ReleaseVersions` neither
/// version nor release actions exist (400); variant actions require
/// `Policy::VariantActions` (400 before 2025-08-18).
pub(super) fn decode(
    actions: Vec<Wire<Value, Value>>,
    version: ApiVersion,
) -> Result<Decoded, ApiError> {
    let releases = actions.first().is_some_and(Wire::is_release);
    if let Some(index) = actions.iter().position(|a| a.is_release() != releases) {
        return Err(invalid(
            index,
            "release actions cannot be mixed with other action kinds in one request",
        ));
    }
    if releases {
        return decode_releases(actions, version);
    }
    if let Some(index) = actions.iter().position(Wire::is_variant) {
        return decode_variants(actions, version, index);
    }
    decode_documents(actions, version)
}

fn decode_releases(
    actions: Vec<Wire<Value, Value>>,
    version: ApiVersion,
) -> Result<Decoded, ApiError> {
    if !Policy::ReleaseVersions.applies(version) {
        return Err(invalid(
            0,
            "version and release actions need API version 2025-02-19 or later",
        ));
    }
    decode_homogeneous(actions, "not a release action", |one| match one {
        DecodedOne::Release(action) => Some(action),
        DecodedOne::Document(_) | DecodedOne::Variant(_) => None,
    })
    .map(Decoded::Release)
}

fn decode_variants(
    actions: Vec<Wire<Value, Value>>,
    version: ApiVersion,
    first_variant: usize,
) -> Result<Decoded, ApiError> {
    if !Policy::VariantActions.applies(version) {
        return Err(invalid(
            first_variant,
            "variant actions need API version 2025-08-18 or later",
        ));
    }
    let variants = actions.first().is_some_and(Wire::is_variant);
    if let Some(index) = actions.iter().position(|a| a.is_variant() != variants) {
        return Err(invalid(
            index,
            "document and variant actions cannot be mixed in one request",
        ));
    }
    decode_homogeneous(actions, "not a variant action", |one| match one {
        DecodedOne::Variant(action) => Some(action),
        DecodedOne::Document(_) | DecodedOne::Release(_) => None,
    })
    .map(Decoded::Variant)
}

fn decode_homogeneous<T>(
    actions: Vec<Wire<Value, Value>>,
    mismatch: &str,
    extract: impl Fn(DecodedOne) -> Option<T>,
) -> Result<Vec<T>, ApiError> {
    actions
        .into_iter()
        .enumerate()
        .map(|(index, wire)| {
            let one = decode_one(wire).map_err(|e| invalid(index, &e.to_string()))?;
            extract(one).ok_or_else(|| invalid(index, mismatch))
        })
        .collect()
}

fn decode_documents(
    actions: Vec<Wire<Value, Value>>,
    version: ApiVersion,
) -> Result<Decoded, ApiError> {
    let versions = Policy::ReleaseVersions.applies(version);
    let mut decoded = Vec::with_capacity(actions.len());
    let mut spelled = Vec::with_capacity(actions.len());
    for (index, wire) in actions.into_iter().enumerate() {
        spelled.push(target_field(&wire));
        let DecodedOne::Document(action) =
            decode_one(wire).map_err(|error| invalid(index, &error.to_string()))?
        else {
            return Err(invalid(
                index,
                "action kind does not match document action batch",
            ));
        };
        if !versions && matches!(action, Action::Version(_)) {
            return Err(invalid(
                index,
                "version and release actions need API version 2025-02-19 or later",
            ));
        }
        decoded.push(action);
    }
    Ok(Decoded::Document(decoded, Spellings(spelled)))
}

/// The single exhaustive dispatch over every [`Wire`] action variant.
fn decode_one(wire: Wire<Value, Value>) -> Result<DecodedOne, DecodeError> {
    Ok(match wire {
        Wire::Create(a) => DecodedOne::Document(create(a)?),
        Wire::Edit(a) => DecodedOne::Document(edit(a)?),
        Wire::Publish(a) => DecodedOne::Document(publish(a)?),
        Wire::Unpublish(a) => DecodedOne::Document(Action::Unpublish {
            draft: target_id(a.draft_id, a.version_id)?,
            published: a.published_id,
        }),
        Wire::Delete(a) => DecodedOne::Document(Action::Delete {
            published: a.published_id,
            include_drafts: a.include_drafts,
            history: delete_history(a.purge),
        }),
        Wire::Discard(a) => DecodedOne::Document(Action::Discard {
            target: target_id(a.draft_id, a.version_id)?,
            history: delete_history(a.purge),
            if_revision: None,
        }),
        Wire::ReplaceDraft(a) => DecodedOne::Document(Action::ReplaceDraft {
            published: a.published_id,
            document: document(a.attributes)?,
        }),
        Wire::VersionCreate(a) => DecodedOne::Document(version_create(a)?),
        Wire::VersionDiscard(a) => DecodedOne::Document(Action::Version(VersionAction::Discard {
            version: a.version_id,
            history: delete_history(a.purge),
            if_revision: None,
        })),
        Wire::VersionReplace(a) => DecodedOne::Document(Action::Version(VersionAction::Replace {
            document: document(a.document)?,
        })),
        Wire::VersionUnpublish(a) => {
            DecodedOne::Document(Action::Version(VersionAction::Unpublish {
                version: a.version_id,
                published: a.published_id,
            }))
        }
        Wire::ReleaseCreate(a) => DecodedOne::Release(release::create(a)),
        Wire::ReleaseEdit(a) => DecodedOne::Release(release::edit(a)?),
        Wire::ReleasePublish(a) => DecodedOne::Release(release::publish(a)),
        Wire::ReleaseArchive(a) => DecodedOne::Release(release::archive(a)),
        Wire::ReleaseUnarchive(a) => DecodedOne::Release(release::unarchive(a)),
        Wire::ReleaseSchedule(a) => DecodedOne::Release(release::schedule(a)?),
        Wire::ReleaseUnschedule(a) => DecodedOne::Release(release::unschedule(a)),
        Wire::ReleaseDelete(a) => DecodedOne::Release(release::delete(a)),
        Wire::ReleaseImport(a) => DecodedOne::Release(release::import(a)?),
        Wire::VariantDefinitionCreate(a) => DecodedOne::Variant(variant::def_create(a)?),
        Wire::VariantDefinitionEdit(a) => DecodedOne::Variant(variant::def_edit(a)?),
        Wire::VariantDefinitionDelete(a) => DecodedOne::Variant(variant::def_delete(a)),
        Wire::DocumentVariantCreate(a) => DecodedOne::Variant(variant::doc_create(a)?),
        Wire::DocumentVariantEdit(a) => DecodedOne::Variant(variant::doc_edit(a)?),
        Wire::DocumentVariantPublish(a) => DecodedOne::Variant(variant::doc_publish(a)?),
        Wire::DocumentVariantUnpublish(a) => DecodedOne::Variant(variant::doc_unpublish(a)?),
        Wire::DocumentVariantDelete(a) => DecodedOne::Variant(variant::doc_delete(a)?),
    })
}

fn create(a: CreateAction<Value>) -> Result<Action, DecodeError> {
    Ok(Action::Create {
        published: a.published_id,
        document: document(a.attributes)?,
        if_exists: match a.if_exists {
            WireIfExists::Fail => IfExists::Fail,
            WireIfExists::Ignore => IfExists::Ignore,
        },
    })
}

fn edit(a: EditAction<Value>) -> Result<Action, DecodeError> {
    Ok(Action::Edit {
        patch: ActionPatch::decode(&a.patch)?,
        target: target_id(a.draft_id, a.version_id)?,
        published: a.published_id,
    })
}

fn publish(a: PublishAction) -> Result<Action, DecodeError> {
    Ok(Action::Publish {
        source: target_id(a.draft_id, a.version_id)?,
        published: a.published_id,
        if_source_revision: a.if_draft_revision_id,
        if_published_revision: a.if_published_revision_id,
    })
}

/// `version.create`: form A (`document`) or form B (`baseId` and
/// `versionId`, with `ifBaseRevisionId`), never both.
fn version_create(a: VersionCreateAction<Value>) -> Result<Action, DecodeError> {
    let created = match (a.document, a.base_id, a.version_id) {
        (Some(body), None, None) if a.if_base_revision_id.is_none() => VersionCreate::Document {
            published: a.published_id,
            document: document(body)?,
        },
        (None, Some(base), Some(version)) => VersionCreate::Copy {
            published: a.published_id,
            base,
            version,
            if_base_revision: a.if_base_revision_id,
        },
        _ => return Err(DecodeError::VersionCreateForm),
    };
    Ok(Action::Version(VersionAction::Create(created)))
}

/// `purge` of a delete or discard (shared across document and variant actions).
pub(super) fn delete_history(purge: Option<bool>) -> DeleteHistory {
    match purge {
        Some(true) => DeleteHistory::Purge,
        Some(false) | None => DeleteHistory::Keep,
    }
}

fn document(body: Value) -> Result<Document, DecodeError> {
    Ok(Document::from_client(body)?)
}

fn invalid(index: usize, description: &str) -> ApiError {
    invalid_action(index, &description)
}
