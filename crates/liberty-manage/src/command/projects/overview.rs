//! `project.overview`: a project at a glance, for the console's home page.
//! Each section appears only when the caller may run the list it summarises
//! (its catalog row's grant, [`Requirement::permission`]), so the overview
//! never shows more than the sections themselves would. Exact database
//! facts only, every count bounded ([`ManagementLimits`]); runtime metrics
//! (latency, cache ratios, listener lag) stay with the metrics pipeline.
//!
//! [`Requirement::permission`]: crate::Requirement::permission

use liberty_core::{ContentMcpPolicy, DatasetName, ManagementLimits, Timestamp};
use liberty_store::{
    CappedCount, DatasetActivityRow, ManageCatalog, MemberCountRow, ProjectStorageRow,
    WebhookHealthRow,
};
use schemars::JsonSchema;
use serde::Serialize;

use super::Overview;
use crate::command::{access_requests, datasets, hooks, invites, members, tokens};
use crate::service::{Call, ManageTx, ReadCommand};

/// A project at a glance. A section is absent when the caller may not run
/// the list it summarises.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectOverview {
    /// Maximum level of Content MCP tools allowed (`read`, `drafts`, or `publish`).
    pub content_mcp_policy: ContentMcpPolicy,
    /// Project totals, restricted to callers with project usage access.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage: Option<ProjectStorage>,
    /// The most recently committed datasets (`dataset.list`'s grant).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datasets: Option<Vec<DatasetActivity>>,
    /// Members, invitations and access requests (the grant of
    /// `member.list`, `invite.list` and `access_request.list`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub members: Option<MemberCounts>,
    /// API tokens (`token.list`'s grant).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u32>,
    /// Webhook delivery (`hook.list`'s grant).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhooks: Option<WebhookHealth>,
}

/// Project totals, independent of the recent dataset list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectStorage {
    /// Live datasets.
    pub datasets: u32,
    /// Documents, including drafts and versions.
    pub documents: Bounded,
    /// Distinct stored originals, including claims awaiting cleanup.
    pub assets: Bounded,
    /// Combined size in bytes, absent when the count exceeds the cap.
    pub original_bytes: Option<u64>,
}

impl From<ProjectStorageRow> for ProjectStorage {
    fn from(row: ProjectStorageRow) -> Self {
        Self {
            datasets: row.datasets,
            documents: row.documents.into(),
            assets: row.assets.into(),
            original_bytes: row.original_bytes,
        }
    }
}

/// A count read up to a cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Bounded {
    /// The count, at most the cap.
    pub value: u32,
    /// Whether there are more than `value` ("10,000+").
    pub capped: bool,
}

/// One dataset's activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DatasetActivity {
    /// Its name.
    pub name: DatasetName,
    /// Its highest sequence number; `null` before its first transaction.
    pub head_seq: Option<i64>,
    /// When the transaction at `headSeq` was committed, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub last_commit_at: Option<String>,
    /// Its documents, drafts and versions included.
    pub documents: Bounded,
    /// Committed transactions not yet sequenced: listeners and webhooks
    /// see them once sequenced.
    pub unsequenced: Bounded,
    /// When the oldest of those was committed, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub oldest_unsequenced_at: Option<String>,
    /// Active mirror replica metadata when this dataset is mirrored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<datasets::MirrorInfo>,
}

/// A project's people.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemberCounts {
    /// Direct members.
    pub direct: u32,
    /// Invitations neither accepted nor revoked.
    pub pending_invitations: u32,
    /// Access requests awaiting an approver.
    pub pending_access_requests: u32,
}

/// How a project's webhooks deliver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebhookHealth {
    /// Hooks that deliver.
    pub live: u32,
    /// Hooks that are disabled.
    pub disabled: u32,
    /// Messages waiting for a delivery, or being retried.
    pub pending: Bounded,
    /// Attempts in the window that delivered.
    pub succeeded: Bounded,
    /// Attempts in the window that failed.
    pub failed: Bounded,
    /// The window, in seconds.
    pub window_seconds: u64,
    /// The latest failed attempt in the window, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub last_failure_at: Option<String>,
}

/// One bounded read per section the caller may see, on the call's one
/// transaction; O(sections) statements.
impl ReadCommand for Overview {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let (scope, project) = (call.scope(), &self.project);
        let cap = ManagementLimits::OVERVIEW_COUNT_CAP;
        let row = ManageCatalog::project(tx.conn(), scope, project).await?;
        let mut overview = ProjectOverview {
            content_mcp_policy: super::Summary::scoped(call, row)?.content_mcp_policy,
            storage: None,
            datasets: None,
            members: None,
            tokens: None,
            webhooks: None,
        };
        if call.may::<datasets::List>() {
            if call.memberships().is_none_or(|m| {
                m.may_in_project(
                    Some(project),
                    liberty_auth::ProjectPermission::InspectTelemetry,
                )
            }) {
                let storage =
                    ManageCatalog::project_storage(tx.conn(), scope, project, cap).await?;
                overview.storage = Some(storage.into());
            }
            let top = ManagementLimits::OVERVIEW_DATASETS;
            let rows = ManageCatalog::dataset_activity(tx.conn(), scope, project, top, cap).await?;
            let mut mirrors =
                ManageCatalog::mirror_states_in_project(tx.conn(), scope, project).await?;
            overview.datasets = Some(
                rows.into_iter()
                    .map(|row| {
                        let mirror = mirrors.remove(&row.name).map(datasets::MirrorInfo::from);
                        DatasetActivity {
                            mirror,
                            ..DatasetActivity::from(row)
                        }
                    })
                    .collect(),
            );
        }
        if call.may::<members::List>()
            && call.may::<invites::List>()
            && call.may::<access_requests::List>()
        {
            let row = ManageCatalog::member_counts(tx.conn(), scope, project).await?;
            overview.members = Some(row.into());
        }
        if call.may::<tokens::List>() {
            overview.tokens = Some(ManageCatalog::robot_count(tx.conn(), scope, project).await?);
        }
        if call.may::<hooks::List>() {
            let window = ManagementLimits::OVERVIEW_WINDOW;
            let row = ManageCatalog::webhook_health(tx.conn(), scope, project, window, cap).await?;
            overview.webhooks = Some(WebhookHealth::of(row, window.as_secs()));
        }
        Ok(overview)
    }
}

impl From<CappedCount> for Bounded {
    fn from(count: CappedCount) -> Self {
        Self {
            value: count.value,
            capped: count.capped,
        }
    }
}

fn text(at: Option<Timestamp>) -> Option<String> {
    at.map(Timestamp::event_text)
}

impl From<DatasetActivityRow> for DatasetActivity {
    fn from(row: DatasetActivityRow) -> Self {
        Self {
            name: row.name,
            head_seq: row.head_seq,
            last_commit_at: text(row.last_commit_at),
            documents: row.documents.into(),
            unsequenced: row.unsequenced.into(),
            oldest_unsequenced_at: text(row.oldest_unsequenced_at),
            mirror: None,
        }
    }
}

impl From<MemberCountRow> for MemberCounts {
    fn from(row: MemberCountRow) -> Self {
        Self {
            direct: row.direct,
            pending_invitations: row.pending_invitations,
            pending_access_requests: row.pending_access_requests,
        }
    }
}

impl WebhookHealth {
    fn of(row: WebhookHealthRow, window_seconds: u64) -> Self {
        Self {
            live: row.live,
            disabled: row.disabled,
            pending: row.pending.into(),
            succeeded: row.succeeded.into(),
            failed: row.failed.into(),
            window_seconds,
            last_failure_at: text(row.last_failure_at),
        }
    }
}
