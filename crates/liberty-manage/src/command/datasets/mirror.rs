//! `dataset.mirror.status` and `dataset.mirror.promote`: inspect an active
//! one-way mirror replica and explicitly promote it to a writable dataset.
//! Promotion is destructive (irreversibly ends read-only replica protection),
//! so generated front ends confirm it against the active mirror incarnation
//! (`mirror_state.created_at`).
//! Human review: cutover authorization and audit trail.

use futures_util::future::BoxFuture;
use liberty_core::{DatasetName, ProjectId, Timestamp};
use liberty_store::{
    ManageCatalog, MirrorPromoteOutcome, MirrorStateRow, MirrorStatus as StoreMirrorStatus,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{impl_dataset_destructive_handler, named, scope_of};
use crate::audit::Change;
use crate::error::{Conflict, Error, Result};
use crate::service::{
    Applied, Call, Handler as _, ManageTx, ReadCommand, RowIdentity, target_gone,
};

/// Lifecycle state of a mirrored dataset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MirrorStateKind {
    /// Importing the opening baseline snapshot.
    Bootstrapping,
    /// Continuously streaming live source transactions.
    Streaming,
    /// Gracefully paused at a transaction boundary; resumable.
    Paused,
    /// Stopped fail-closed after a gap or reset; requires rebaseline.
    Failed,
}

impl From<StoreMirrorStatus> for MirrorStateKind {
    fn from(status: StoreMirrorStatus) -> Self {
        match status {
            StoreMirrorStatus::Bootstrapping => Self::Bootstrapping,
            StoreMirrorStatus::Streaming => Self::Streaming,
            StoreMirrorStatus::Paused => Self::Paused,
            StoreMirrorStatus::Failed => Self::Failed,
        }
    }
}

/// Sanitized mirror status shown to authorized callers (CLI, MCP, Console).
/// Never exposes source credentials, raw document content, or opaque cursors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MirrorInfo {
    /// Sanitized source base URL (origin/path only, no credentials or query).
    pub source_url: String,
    /// Source dataset name.
    pub source_dataset: String,
    /// Pinned source API version.
    pub api_version: String,
    /// Current lifecycle state.
    pub state: MirrorStateKind,
    /// Whether a resumable checkpoint cursor is stored.
    pub has_cursor: bool,
    /// Last source transaction id committed on this replica.
    pub last_transaction_id: Option<String>,
    /// Cumulative documents synced.
    pub documents_synced: i64,
    /// Cumulative source transactions applied.
    pub transactions_synced: i64,
    /// Cumulative asset binaries verified and stored.
    pub assets_synced: i64,
    /// When the last baseline chunk or live transaction synced, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub last_synced_at: Option<String>,
    /// Safe redacted error category if `state == "failed"`.
    pub last_error: Option<String>,
    /// When mirror state was last updated, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub updated_at: String,
}

impl From<MirrorStateRow> for MirrorInfo {
    fn from(row: MirrorStateRow) -> Self {
        Self {
            source_url: row.source_url,
            source_dataset: row.source_dataset,
            api_version: row.api_version,
            state: row.state.into(),
            has_cursor: row.last_event_id.is_some(),
            last_transaction_id: row.last_transaction_id,
            documents_synced: row.documents_synced,
            transactions_synced: row.transactions_synced,
            assets_synced: row.assets_synced,
            last_synced_at: row.last_synced_at.map(Timestamp::event_text),
            last_error: row.last_error,
            updated_at: row.updated_at.event_text(),
        }
    }
}

/// `dataset.mirror.status`: inspect whether a dataset is a read-only mirror
/// replica and return its sanitized replication status.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MirrorStatus {
    /// The project.
    pub project: ProjectId,
    /// The dataset.
    pub dataset: DatasetName,
}

/// `dataset.mirror.promote`: explicitly unlock a mirrored replica for normal
/// production writes, webhooks, and scheduled releases.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MirrorPromote {
    /// The project.
    pub project: ProjectId,
    /// The dataset.
    pub dataset: DatasetName,
    /// Allow promotion even when the mirror is in `failed` or `bootstrapping` state.
    #[serde(default)]
    pub force: bool,
}

/// What `dataset.mirror.promote` unlocked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MirrorPromoted {
    /// The promoted dataset.
    pub dataset: DatasetName,
    /// The mirror state right before cutover.
    pub previous_state: MirrorStateKind,
    /// Cumulative documents that had been synced at cutover.
    pub documents_synced: i64,
    /// Cumulative transactions that had been synced at cutover.
    pub transactions_synced: i64,
}

impl ReadCommand for MirrorStatus {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Option<MirrorInfo>> {
        let scope = scope_of(&self.project, &self.dataset);
        let row = ManageCatalog::mirror_state(tx.conn(), call.scope(), &scope)
            .await
            .map_err(target_gone)?;
        Ok(row.map(MirrorInfo::from))
    }
}

impl MirrorPromote {
    async fn promote(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Applied<MirrorPromoted>> {
        let scope = scope_of(&self.project, &self.dataset);
        let outcome = ManageCatalog::promote_mirror(tx.conn(), call.scope(), &scope, self.force)
            .await
            .map_err(target_gone)?;
        let row = match outcome {
            MirrorPromoteOutcome::Promoted(row) => row,
            MirrorPromoteOutcome::NotMirrored => {
                return Err(Error::Conflict(Conflict::MirrorNotActive));
            }
            MirrorPromoteOutcome::FailedRequiresForce(_) => {
                return Err(Error::Conflict(Conflict::MirrorFailedRequiresForce));
            }
        };
        let change = self.plan()?;
        Ok(Applied {
            output: MirrorPromoted {
                dataset: self.dataset,
                previous_state: row.state.into(),
                documents_synced: row.documents_synced,
                transactions_synced: row.transactions_synced,
            },
            change,
        })
    }
}

fn mirror_identity<'a>(
    project: &'a ProjectId,
    dataset: &'a DatasetName,
    call: &'a Call<'a>,
    tx: &'a mut ManageTx,
) -> BoxFuture<'a, Result<RowIdentity>> {
    Box::pin(async move {
        let scope = scope_of(project, dataset);
        let micros = ManageCatalog::lock_mirror(tx.conn(), call.scope(), &scope)
            .await
            .map_err(target_gone)?
            .ok_or(Error::Conflict(Conflict::MirrorNotActive))?;
        Ok(RowIdentity::created_at(micros))
    })
}

impl_dataset_destructive_handler!(
    MirrorPromote,
    MirrorPromoted,
    |cmd: &MirrorPromote| {
        let after = named(&cmd.dataset).with("force", &cmd.force);
        Ok(Change::updated(named(&cmd.dataset), after))
    },
    mirror_identity,
    MirrorPromote::promote
);
