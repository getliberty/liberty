//! Wire release actions (`liberty_wire::actions::Release*`) as typed
//! [`liberty_mutate::ReleaseAction`]s (M5-F1/R3).

use liberty_core::{DocumentId, ReleaseId, Timestamp};
use liberty_mutate::{
    CompiledPatch, MutationDecodeErrorKind, ReleaseAction, ReleaseIfExists, decode_action_patch,
};
use liberty_value::Value;
use liberty_wire::actions::{
    ReleaseCreateAction, ReleaseEditAction, ReleaseIfExists as WireReleaseIfExists,
    ReleaseImportAction, ReleaseScheduleAction, ReleaseStepAction,
};

/// Why one wire release action cannot be decoded.
#[derive(Debug, thiserror::Error)]
pub(super) enum ReleaseDecodeError {
    /// Its patch does not decode or compile.
    #[error(transparent)]
    Patch(#[from] MutationDecodeErrorKind),
    /// The release id does not form a valid `_.releases.<id>` document id.
    #[error("invalid release id `{release}`: {reason}")]
    InvalidReleaseId {
        /// The release id given.
        release: ReleaseId,
        /// Why it is invalid.
        reason: String,
    },
    /// `publishAt` is not a valid ISO 8601 / RFC 3339 timestamp.
    #[error("invalid publishAt timestamp: {0}")]
    InvalidPublishAt(String),
    /// `release.import` had neither or both of `attributes` and `document`.
    #[error("release.import requires exactly one of `attributes` or `document`")]
    ImportDocumentForm,
}

pub(super) fn create(c: ReleaseCreateAction<Value>) -> ReleaseAction {
    ReleaseAction::Create {
        release: c.release_id,
        metadata: c.metadata,
    }
}

pub(super) fn edit(e: ReleaseEditAction<Value>) -> Result<ReleaseAction, ReleaseDecodeError> {
    let patch = compile_release_patch(&e.release_id, &e.patch)?;
    Ok(ReleaseAction::Edit {
        release: e.release_id,
        patch,
        if_revision: e.if_revision_id,
    })
}

pub(super) fn publish(s: ReleaseStepAction) -> ReleaseAction {
    ReleaseAction::Publish {
        release: s.release_id,
        if_revision: s.if_revision_id,
    }
}

pub(super) fn archive(s: ReleaseStepAction) -> ReleaseAction {
    ReleaseAction::Archive {
        release: s.release_id,
        if_revision: s.if_revision_id,
    }
}

pub(super) fn unarchive(s: ReleaseStepAction) -> ReleaseAction {
    ReleaseAction::Unarchive {
        release: s.release_id,
        if_revision: s.if_revision_id,
    }
}

pub(super) fn schedule(s: ReleaseScheduleAction) -> Result<ReleaseAction, ReleaseDecodeError> {
    let publish_at = s
        .publish_at
        .parse::<Timestamp>()
        .map_err(|e| ReleaseDecodeError::InvalidPublishAt(e.to_string()))?;
    Ok(ReleaseAction::Schedule {
        release: s.release_id,
        publish_at,
    })
}

pub(super) fn unschedule(s: ReleaseStepAction) -> ReleaseAction {
    ReleaseAction::Unschedule {
        release: s.release_id,
        if_revision: s.if_revision_id,
    }
}

pub(super) fn delete(s: ReleaseStepAction) -> ReleaseAction {
    ReleaseAction::Delete {
        release: s.release_id,
        if_revision: s.if_revision_id,
    }
}

pub(super) fn import(
    import: ReleaseImportAction<Value>,
) -> Result<ReleaseAction, ReleaseDecodeError> {
    let ((Some(document), None) | (None, Some(document))) = (import.attributes, import.document)
    else {
        return Err(ReleaseDecodeError::ImportDocumentForm);
    };
    let if_exists = match import.if_exists {
        WireReleaseIfExists::Fail => ReleaseIfExists::Fail,
        WireReleaseIfExists::Ignore => ReleaseIfExists::Ignore,
        WireReleaseIfExists::Replace => ReleaseIfExists::Replace,
    };
    Ok(ReleaseAction::Import {
        release: import.release_id,
        document,
        if_exists,
    })
}

fn compile_release_patch(
    release: &ReleaseId,
    raw: &Value,
) -> Result<CompiledPatch, ReleaseDecodeError> {
    let target_id: DocumentId =
        release
            .document_id()
            .map_err(|e| ReleaseDecodeError::InvalidReleaseId {
                release: release.clone(),
                reason: format!("{e}"),
            })?;
    Ok(decode_action_patch(target_id, raw)?)
}
