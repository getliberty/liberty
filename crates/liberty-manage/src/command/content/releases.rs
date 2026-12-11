//! Content release lifecycle commands for Content MCP. Every command converts
//! into the exact `liberty_wire::actions::Action::Release*` that
//! `/data/actions` decodes and commits through `Store::commit`.

use liberty_core::{DatasetName, ProjectId, ReleaseId, Rev, Timestamp};
use liberty_wire::actions::{
    Action as WireAction, ReleaseCreateAction, ReleaseEditAction, ReleaseScheduleAction,
    ReleaseStepAction,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{ConfirmTarget, Write, WriteGuard};
use crate::audit::{Change, Fields, Subject};
use crate::error::{Missing, ValidationError};
use crate::service::Validate;

/// Create a new content release. Requires Content MCP policy `drafts` or higher.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseCreate {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The bare release id (no `_.releases.` prefix).
    #[schemars(with = "String")]
    pub release_id: ReleaseId,
    /// Optional release metadata (`title`, `description`, `releaseType`, `intendedPublishAt`).
    #[serde(default)]
    pub metadata: Option<Map<String, Value>>,
}

/// Edit a content release's metadata. Requires Content MCP policy `drafts` or higher.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseEdit {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The bare release id.
    #[schemars(with = "String")]
    pub release_id: ReleaseId,
    /// Patch operations targeting `metadata` paths.
    pub patch: Map<String, Value>,
    /// Optional expected `_rev` of the release document.
    #[serde(default, rename = "ifRevisionID", alias = "ifRevisionId")]
    #[schemars(with = "Option<String>")]
    pub if_revision_id: Option<Rev>,
}

/// Schedule a content release to publish at `publishAt`. Requires Content MCP
/// policy `publish`.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseSchedule {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The bare release id.
    #[schemars(with = "String")]
    pub release_id: ReleaseId,
    /// RFC 3339 / ISO 8601 timestamp when the release should publish.
    #[schemars(extend("format" = "date-time"))]
    pub publish_at: String,
}

fn release_fields(id: &ReleaseId) -> Fields {
    Fields::new().with("releaseId", id)
}

fn release_update(id: &ReleaseId, action: WireAction<Value, Value>) -> Write {
    Write {
        action,
        subject: Subject::Release(id.clone()),
        change: Change::updated(release_fields(id), release_fields(id)),
        guard: WriteGuard::Standard,
    }
}

macro_rules! release_step {
    ($(#[$doc:meta])* $name:ident => $variant:ident) => {
        $(#[$doc])*
        #[derive(Deserialize, JsonSchema)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        pub struct $name {
            /// The selected project.
            pub project: ProjectId,
            /// The target dataset.
            pub dataset: DatasetName,
            /// The bare release id.
            #[schemars(with = "String")]
            pub release_id: ReleaseId,
            /// Optional expected `_rev` of the release document.
            #[serde(default, rename = "ifRevisionID", alias = "ifRevisionId")]
            #[schemars(with = "Option<String>")]
            pub if_revision_id: Option<Rev>,
        }

        impl TryFrom<$name> for Write {
            type Error = ValidationError;

            fn try_from(cmd: $name) -> Result<Self, Self::Error> {
                let id = cmd.release_id.clone();
                Ok(release_update(
                    &id,
                    WireAction::$variant(ReleaseStepAction {
                        release_id: cmd.release_id,
                        if_revision_id: cmd.if_revision_id,
                    }),
                ))
            }
        }
    };
}

release_step!(
    /// Publish (run) a content release immediately. Requires Content MCP policy `publish`.
    ReleasePublish => ReleasePublish
);
release_step!(
    /// Cancel a scheduled content release publication. Requires Content MCP policy `publish`.
    ReleaseUnschedule => ReleaseUnschedule
);
release_step!(
    /// Archive a content release. Requires Content MCP policy `publish`.
    ReleaseArchive => ReleaseArchive
);
release_step!(
    /// Restore an archived content release to active. Requires Content MCP policy `publish`.
    ReleaseUnarchive => ReleaseUnarchive
);

/// Permanently delete an archived or published content release. Destructive:
/// requires Content MCP policy `publish` and typed-id confirmation.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseDelete {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The bare release id to delete.
    #[schemars(with = "String")]
    pub release_id: ReleaseId,
    /// Optional expected `_rev` of the release document.
    #[serde(default, rename = "ifRevisionID", alias = "ifRevisionId")]
    #[schemars(with = "Option<String>")]
    pub if_revision_id: Option<Rev>,
}

impl Validate for ReleaseEdit {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.patch.is_empty() {
            return Err(ValidationError::Field {
                field: "patch",
                reason: "must contain at least one patch operation".to_owned(),
            });
        }
        Ok(())
    }
}

impl Validate for ReleaseSchedule {
    fn validate(&self) -> Result<(), ValidationError> {
        self.publish_at
            .parse::<Timestamp>()
            .map(drop)
            .map_err(|error| ValidationError::Field {
                field: "publishAt",
                reason: format!("invalid RFC 3339 timestamp: {error}"),
            })
    }
}

impl TryFrom<ReleaseCreate> for Write {
    type Error = ValidationError;

    fn try_from(cmd: ReleaseCreate) -> Result<Self, Self::Error> {
        let id = cmd.release_id.clone();
        Ok(Self {
            action: WireAction::ReleaseCreate(ReleaseCreateAction {
                release_id: cmd.release_id,
                metadata: cmd.metadata.map(Value::Object),
            }),
            subject: Subject::Release(id.clone()),
            change: Change::created(release_fields(&id)),
            guard: WriteGuard::Standard,
        })
    }
}

impl TryFrom<ReleaseEdit> for Write {
    type Error = ValidationError;

    fn try_from(cmd: ReleaseEdit) -> Result<Self, Self::Error> {
        let id = cmd.release_id.clone();
        Ok(release_update(
            &id,
            WireAction::ReleaseEdit(ReleaseEditAction {
                release_id: cmd.release_id,
                patch: Value::Object(cmd.patch),
                if_revision_id: cmd.if_revision_id,
            }),
        ))
    }
}

impl TryFrom<ReleaseSchedule> for Write {
    type Error = ValidationError;

    fn try_from(cmd: ReleaseSchedule) -> Result<Self, Self::Error> {
        let id = cmd.release_id.clone();
        Ok(release_update(
            &id,
            WireAction::ReleaseSchedule(ReleaseScheduleAction {
                release_id: cmd.release_id,
                publish_at: cmd.publish_at,
            }),
        ))
    }
}

impl TryFrom<ReleaseDelete> for Write {
    type Error = ValidationError;

    fn try_from(cmd: ReleaseDelete) -> Result<Self, Self::Error> {
        let doc_id = cmd
            .release_id
            .document_id()
            .map_err(|error| ValidationError::Field {
                field: "releaseId",
                reason: error.to_string(),
            })?;
        let subject = Subject::Release(cmd.release_id.clone());
        Ok(Self {
            action: WireAction::ReleaseDelete(ReleaseStepAction {
                release_id: cmd.release_id.clone(),
                if_revision_id: cmd.if_revision_id,
            }),
            subject: subject.clone(),
            change: Change::deleted(release_fields(&cmd.release_id)),
            guard: WriteGuard::Destructive(ConfirmTarget {
                subject,
                doc_ids: vec![doc_id],
                missing: Missing::Release,
            }),
        })
    }
}
