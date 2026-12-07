//! An approver's statements on the access requests of a project of the
//! scope: list them, lock one and close it (accepted or declined).
//! Approving admits the requester with the member statements
//! (`projects/members.rs`) on the call's one transaction, so the
//! membership and the request's status change together.
//! Human review: auth, tenancy, transactions.

use std::num::NonZeroU8;
use std::time::Duration;

use liberty_core::{AccessRequestId, ProjectId};
use sqlx::PgConnection;

use super::{AccessRequestRow, AccessRequestStatus, StoredAccessRequest, seconds};
use crate::error::StoreError;
use crate::manage::{ManageCatalog, TenantScope};
use crate::pool::MapQueryExt as _;

/// A request locked for review, and whether it is still within its
/// lifetime (by the database clock).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRequestLock {
    /// The request as stored.
    pub request: StoredAccessRequest,
    /// Whether it was made within the lifetime.
    pub live: bool,
}

impl ManageCatalog {
    /// The access requests of `project` in id order, after `after`, at most
    /// `limit`: O(log n + k) over `access_requests_project`.
    pub async fn access_request_page(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        after: Option<&AccessRequestId>,
        limit: NonZeroU8,
    ) -> Result<Vec<StoredAccessRequest>, StoreError> {
        let page = scope.project_page(project, after.map(AccessRequestId::as_str), limit)?;
        sqlx::query_as!(
            AccessRequestRow,
            r#"SELECT r.request_id, r.project_id, r.requested_by, r.type AS kind,
                      r.requested_role, r.note, r.request_url, r.status,
                      r.created_at, r.updated_at, r.updated_by
               FROM public.projects p
               JOIN public.access_requests r ON r.project_id = p.project_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2
                 AND r.request_id > COALESCE($3::text, '')
               ORDER BY r.request_id LIMIT $4"#,
            &page.projects as &[&str],
            page.project,
            page.after,
            page.limit,
        )
        .fetch_decoded_all(conn)
        .await
    }

    /// Locks request `id` of `project` until the transaction ends.
    /// `None` when the project has no such request;
    /// [`StoreError::ProjectNotFound`] when the scope does not hold it.
    pub async fn lock_access_request(
        conn: &mut PgConnection,
        scope: &TenantScope,
        (project, id): (&ProjectId, &AccessRequestId),
        lifetime: Duration,
    ) -> Result<Option<AccessRequestLock>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let row = sqlx::query_file!(
            "src/manage/projects/access_requests/lock.sql",
            &scope.project_ids() as &[&str],
            project.as_str(),
            id.as_str(),
            seconds(lifetime),
        )
        .fetch_optional(conn)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let request = AccessRequestRow {
            request_id: row.request_id,
            project_id: row.project_id,
            requested_by: row.requested_by,
            kind: row.kind,
            requested_role: row.requested_role,
            note: row.note,
            request_url: row.request_url,
            status: row.status,
            created_at: row.created_at,
            updated_at: row.updated_at,
            updated_by: row.updated_by,
        };
        Ok(Some(AccessRequestLock {
            request: request.try_into()?,
            live: row.live,
        }))
    }

    /// Closes pending request `id` of `project` as `status`, by `actor`.
    /// `None` when the project has no such pending request;
    /// [`StoreError::ProjectNotFound`] when the scope does not hold it.
    pub async fn close_access_request(
        conn: &mut PgConnection,
        scope: &TenantScope,
        (project, id): (&ProjectId, &AccessRequestId),
        status: AccessRequestStatus,
        actor: &str,
    ) -> Result<Option<StoredAccessRequest>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let row = sqlx::query_file_as!(
            AccessRequestRow,
            "src/manage/projects/access_requests/close.sql",
            &scope.project_ids() as &[&str],
            project.as_str(),
            id.as_str(),
            status.as_str(),
            actor,
        )
        .fetch_optional(conn)
        .await?;
        row.map(TryInto::try_into).transpose()
    }
}
