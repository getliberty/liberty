//! `dataset.fork`: clone a live dataset into a new writable dataset in the same
//! project — instantly from HEAD, or from a historical timestamp/revision.
//! Inherits the source dataset's ACL mode (and asset access) when `aclMode` is
//! omitted so a private dataset is never silently exposed as public.
//! Human review: tenant scope, ACL inheritance, and audit trail.

use futures_util::future::BoxFuture;
use liberty_core::{AclMode, DatasetName, ProjectId, Timestamp, TransactionId};
use liberty_store::{ForkDataset, ForkPoint, ManageCatalog, StoreError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Summary, Visibility, named, scope_of};
use crate::audit::{Change, Subject};
use crate::error::{Conflict, Error, Result, ValidationError};
use crate::service::{Applied, Call, Handler, ManageTx, Validate, target_gone};

/// `dataset.fork`: fork a live dataset into a new writable dataset in the same
/// project, either instantly at HEAD or at a historical timestamp or revision.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fork {
    /// The project containing both source and target datasets.
    pub project: ProjectId,
    /// Existing live source dataset to fork from.
    pub source: DatasetName,
    /// New target dataset name (must differ from `source` and be free).
    pub target: DatasetName,
    /// Access mode for the new dataset; inherits the source dataset's ACL mode when omitted.
    #[serde(default)]
    pub acl_mode: Option<Visibility>,
    /// Optional description for the new dataset. Never audited.
    #[serde(default)]
    pub description: Option<String>,
    /// Optional UTC RFC 3339 timestamp for a time-travel fork (mutually exclusive with `atRevision`).
    #[serde(default)]
    #[schemars(with = "Option<String>", extend("format" = "date-time"))]
    pub at_time: Option<Timestamp>,
    /// Optional sequenced transaction id for a time-travel fork (mutually exclusive with `atTime`).
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub at_revision: Option<TransactionId>,
}

/// What `dataset.fork` created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Forked {
    /// The new dataset's name and access mode.
    #[serde(flatten)]
    pub summary: Summary,
    /// The source dataset that was forked.
    pub source: DatasetName,
    /// Live documents copied or reconstructed into the forked dataset.
    pub documents_copied: u64,
    /// Asset documents (`sanity.imageAsset` / `sanity.fileAsset`) linked in the forked dataset.
    pub assets_linked: u64,
    /// Resolved source log sequence number for time-travel forks; absent for HEAD forks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_seq: Option<u64>,
}

impl Fork {
    fn fork_point(&self) -> Option<ForkPoint> {
        if let Some(ts) = self.at_time {
            Some(ForkPoint::Time(ts))
        } else {
            self.at_revision.clone().map(ForkPoint::Revision)
        }
    }

    fn audit_change(&self, effective_acl: Option<AclMode>) -> Change {
        let mut after = named(&self.target).with("source", &self.source);
        if let Some(acl) = effective_acl {
            after = after.with("aclMode", &acl);
        }
        if let Some(at) = self.at_time {
            after = after.with("atTime", &at);
        }
        if let Some(rev) = &self.at_revision {
            after = after.with("atRevision", rev);
        }
        Change::created(after)
    }
}

impl Validate for Fork {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        if self.source == self.target {
            return Err(ValidationError::Field {
                field: "target",
                reason: "target dataset must differ from source dataset".to_owned(),
            });
        }
        if self.at_time.is_some() && self.at_revision.is_some() {
            return Err(ValidationError::Field {
                field: "atRevision",
                reason: "specify either atTime or atRevision, not both".to_owned(),
            });
        }
        Ok(())
    }
}

impl Handler for Fork {
    fn subject(&self) -> Subject {
        Subject::Dataset(self.target.clone())
    }

    fn plan(&self) -> Result<Change> {
        Ok(self.audit_change(self.acl_mode.map(Visibility::acl_mode)))
    }

    fn preview<'a>(
        &'a self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Change>> {
        Box::pin(async move {
            let source_scope = scope_of(&self.project, &self.source);
            let source_acl = ManageCatalog::dataset_acl(tx.conn(), call.scope(), &source_scope)
                .await
                .map_err(target_gone)?;
            let effective = self.acl_mode.map_or(source_acl, Visibility::acl_mode);
            Ok(self.audit_change(Some(effective)))
        })
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Forked>>> {
        Box::pin(async move {
            let point = self.fork_point();
            let request = ForkDataset {
                project: &self.project,
                source: &self.source,
                target: &self.target,
                acl: self.acl_mode.map(Visibility::acl_mode),
                description: self.description.as_deref(),
                at: point.as_ref(),
                created_by: call.actor_id,
            };
            let forked = ManageCatalog::fork_dataset(tx.conn(), call.scope(), &request)
                .await
                .map_err(|error| match error {
                    StoreError::DatasetExists(_) => Error::Conflict(Conflict::DatasetExists),
                    StoreError::HistoryPruned => Error::Conflict(Conflict::ForkHistoryPruned),
                    StoreError::RevisionNotFound(_) => {
                        Error::Conflict(Conflict::ForkRevisionNotFound)
                    }
                    StoreError::ReadOnlyMirrorReplica(_) => {
                        Error::Conflict(Conflict::ForkMirrorNotReady)
                    }
                    StoreError::ForkAssetUnavailable(_) => {
                        Error::Conflict(Conflict::ForkAssetUnavailable)
                    }
                    other => target_gone(other),
                })?;
            let change = self.audit_change(Some(forked.dataset.acl_mode));
            Ok(Applied {
                output: Forked {
                    summary: forked.dataset.into(),
                    source: self.source,
                    documents_copied: forked.documents_copied,
                    assets_linked: forked.assets_linked,
                    source_seq: forked.source_seq,
                },
                change,
            })
        })
    }
}
