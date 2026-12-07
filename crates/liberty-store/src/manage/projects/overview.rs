//! A project's overview (`project.overview`): its most recently committed
//! datasets, its people, its API tokens and the health of its webhooks,
//! each read with one bounded statement on the call's one transaction, so
//! the sections agree with each other (one snapshot). Large counts stop at
//! a cap and say so ([`CappedCount`]); nothing here scans a table.
//! Human review: tenant scope.

use std::num::NonZeroU8;
use std::time::Duration;

use liberty_core::{DatasetName, ProjectId, Timestamp};
use sqlx::PgConnection;

use super::access_requests::seconds;
use crate::access::RobotResourceKind;
use crate::access::timestamp;
use crate::catalog::decode;
use crate::error::StoreError;
use crate::log::invalid;
use crate::manage::{ManageCatalog, TenantScope};

/// A count read up to a cap: the exact count, or the cap when there are
/// more (`capped`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CappedCount {
    /// The count, at most the cap.
    pub value: u32,
    /// Whether there are more than `value`.
    pub capped: bool,
}

impl CappedCount {
    /// From `probed`, a count of at most `cap + 1` rows (the statement's
    /// `LIMIT`): `cap + 1` means more than `cap`.
    fn probed(column: &'static str, probed: i64, cap: u32) -> Result<Self, StoreError> {
        let count = u32::try_from(probed).map_err(|error| invalid(column, probed, error))?;
        Ok(Self {
            value: count.min(cap),
            capped: count > cap,
        })
    }
}

/// One live dataset's activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetActivityRow {
    /// Its name.
    pub name: DatasetName,
    /// Its highest sequence number; `None` before its first sequenced
    /// transaction.
    pub head_seq: Option<i64>,
    /// When the transaction at `head_seq` was committed.
    pub last_commit_at: Option<Timestamp>,
    /// Its documents (drafts and versions included).
    pub documents: CappedCount,
    /// Its committed transactions not yet sequenced.
    pub unsequenced: CappedCount,
    /// When the oldest of those was committed.
    pub oldest_unsequenced_at: Option<Timestamp>,
}

/// Live content and distinct stored originals claimed by one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectStorageRow {
    /// Live datasets, including those outside the recent list.
    pub datasets: u32,
    /// All documents, including drafts and versions.
    pub documents: CappedCount,
    /// Stored originals, once per digest.
    pub assets: CappedCount,
    /// Combined original sizes when all originals fit the probe.
    pub original_bytes: Option<u64>,
}

/// A project's people.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberCountRow {
    /// Direct members.
    pub direct: u32,
    /// Invitations neither accepted nor revoked.
    pub pending_invitations: u32,
    /// Access requests awaiting an approver.
    pub pending_access_requests: u32,
}

/// The health of a project's live webhooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebhookHealthRow {
    /// Hooks that deliver.
    pub live: u32,
    /// Hooks that are disabled.
    pub disabled: u32,
    /// Messages waiting for a delivery, or being retried.
    pub pending: CappedCount,
    /// Attempts in the window that delivered: over each hook's latest
    /// attempts up to the cap; `capped` when the window holds more.
    pub succeeded: CappedCount,
    /// Attempts in the window that failed, counted as `succeeded` is.
    pub failed: CappedCount,
    /// The latest failed attempt among those counted.
    pub last_failure_at: Option<Timestamp>,
}

fn count(column: &'static str, value: i64) -> Result<u32, StoreError> {
    u32::try_from(value).map_err(|error| invalid(column, value, error))
}

fn at(
    column: &'static str,
    value: Option<time::OffsetDateTime>,
) -> Result<Option<Timestamp>, StoreError> {
    value.map(|value| timestamp(column, value)).transpose()
}

/// The `LIMIT` that tells a count above `cap` from one at it.
fn probe(cap: u32) -> i64 {
    i64::from(cap) + 1
}

impl ManageCatalog {
    /// The live datasets of `project`, most recently committed first, at
    /// most `top`; documents and unsequenced transactions counted up to
    /// `cap`. [`StoreError::ProjectNotFound`] when the scope does not hold
    /// the project. O(datasets · log n + top · cap) (`datasets.sql`).
    pub async fn dataset_activity(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        top: NonZeroU8,
        cap: u32,
    ) -> Result<Vec<DatasetActivityRow>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let rows = sqlx::query_file!(
            "src/manage/projects/overview/datasets.sql",
            &scope.project_ids() as &[&str],
            project.as_str(),
            i64::from(top.get()),
            probe(cap),
        )
        .fetch_all(conn)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(DatasetActivityRow {
                    name: decode("datasets.name", row.name)?,
                    head_seq: row.head_seq,
                    last_commit_at: at("txn_index.committed_at", row.last_commit_at)?,
                    documents: CappedCount::probed("documents", row.documents, cap)?,
                    unsequenced: CappedCount::probed("txn_pending", row.unsequenced, cap)?,
                    oldest_unsequenced_at: at("txn_index.committed_at", row.oldest_unsequenced_at)?,
                })
            })
            .collect()
    }

    /// Index probes across live datasets and the project's claims.
    /// O(datasets · log n + cap + claims inspected · log n).
    pub async fn project_storage(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        cap: u32,
    ) -> Result<ProjectStorageRow, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let row = sqlx::query_file!(
            "src/manage/projects/overview/storage.sql",
            &scope.project_ids() as &[&str],
            project.as_str(),
            probe(cap),
        )
        .fetch_optional(conn)
        .await?
        .ok_or(StoreError::ProjectNotFound)?;
        let assets = CappedCount::probed("asset_claims", row.assets, cap)?;
        let bytes = u64::try_from(row.bytes)
            .map_err(|error| invalid("asset_blobs.size", row.bytes, error))?;
        Ok(ProjectStorageRow {
            datasets: count("dataset_count", row.dataset_count)?,
            documents: CappedCount::probed("documents", row.documents, cap)?,
            assets,
            original_bytes: (!assets.capped).then_some(bytes),
        })
    }

    /// The direct members, pending invitations and pending access requests
    /// of `project`. [`StoreError::ProjectNotFound`] when the scope does
    /// not hold the project. O(members + invitations + requests) index
    /// entries (`members.sql`).
    pub async fn member_counts(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
    ) -> Result<MemberCountRow, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let row = sqlx::query_file!(
            "src/manage/projects/overview/members.sql",
            &scope.project_ids() as &[&str],
            project.as_str(),
        )
        .fetch_optional(conn)
        .await?
        .ok_or(StoreError::ProjectNotFound)?;
        Ok(MemberCountRow {
            direct: count("memberships", row.direct)?,
            pending_invitations: count("invitations", row.pending_invitations)?,
            pending_access_requests: count("access_requests", row.pending_access_requests)?,
        })
    }

    /// The robots `project` manages: `token.list`'s rows.
    /// [`StoreError::ProjectNotFound`] when the scope does not hold the
    /// project. O(log n + robots) (`robots_managed_by`).
    pub async fn robot_count(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
    ) -> Result<u32, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let robots = sqlx::query_scalar!(
            r#"SELECT count(*) AS "robots!" FROM public.projects p
               JOIN public.robots r
                 ON r.managed_by_kind = $3 AND r.managed_by_id = p.project_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2"#,
            &scope.project_ids() as &[&str],
            project.as_str(),
            RobotResourceKind::Project.as_str(),
        )
        .fetch_one(conn)
        .await?;
        count("robots", robots)
    }

    /// The health of `project`'s live webhooks over the last `window`,
    /// counts up to `cap`. [`StoreError::ProjectNotFound`] when the scope
    /// does not hold the project. O(hooks · (log n + cap))
    /// (`webhooks.sql`).
    pub async fn webhook_health(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        window: Duration,
        cap: u32,
    ) -> Result<WebhookHealthRow, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let row = sqlx::query_file!(
            "src/manage/projects/overview/webhooks.sql",
            &scope.project_ids() as &[&str],
            project.as_str(),
            seconds(window),
            probe(cap),
        )
        .fetch_one(conn)
        .await?;
        let attempts = |column, value| {
            CappedCount::probed(column, value, cap).map(|counted| CappedCount {
                capped: counted.capped || row.attempts_capped,
                ..counted
            })
        };
        Ok(WebhookHealthRow {
            live: count("webhooks", row.live)?,
            disabled: count("webhooks", row.disabled)?,
            pending: CappedCount::probed("webhook_messages", row.pending, cap)?,
            succeeded: attempts("webhook_attempts", row.succeeded)?,
            failed: attempts("webhook_attempts", row.failed)?,
            last_failure_at: at("webhook_attempts.started_at", row.last_failure_at)?,
        })
    }
}
