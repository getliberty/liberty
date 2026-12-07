//! Projects in the scope: listing, lookup, creation in an organization
//! of the scope under a generated, Sanity-shaped id (with its first direct
//! member and its first CORS origin in the same transaction), metadata
//! updates and deletion (`writes`).
//! - `members`: direct project memberships: a page in user ID order, and
//!   adding, changing and removing one.
//! - `invitations`: invitations to a project and accepting them.
//! - `inviter`: who issued the invitation a code names, its project locked.
//! - `access_requests`: users asking to join a project or for another role,
//!   and approvers answering them.
//! - `overview`: bounded counts of a project's datasets, people, tokens and
//!   webhooks (`project.overview`).
//! - `writes`: project metadata updates and deletion.

use liberty_core::{OrganizationId, ProjectId, UserId};
use sqlx::{Connection, PgConnection};

use super::savepoint::{Attempt, Refusal, random_id, settle, with_fresh_id};
use super::scope::{ManageCatalog, TenantScope, page_ids};
use crate::catalog::{ProjectRow, StoredProject};
use crate::error::StoreError;
use crate::pool::MapQueryExt as _;

/// A project to create ([`ManageCatalog::create_project`]).
#[derive(Debug, Clone, Copy)]
pub struct ProjectDraft<'a> {
    /// The organization that will own it.
    pub organization: &'a OrganizationId,
    /// Its display name.
    pub display_name: &'a str,
    /// Who joins it as its first direct member, if anyone.
    pub first_member: Option<FirstMember<'a>>,
    /// The CORS origin it allows from the start, if any.
    pub first_cors_origin: Option<FirstOrigin<'a>>,
}

/// A project's first CORS origin, stored by
/// [`ManageCatalog::add_cors_origin`] (so the project's CORS generation
/// moves as for any added origin). The caller normalises it first.
#[derive(Debug, Clone, Copy)]
pub struct FirstOrigin<'a> {
    /// The origin, normalised.
    pub origin: &'a str,
    /// Whether requests from it may carry credentials.
    pub allow_credentials: bool,
}

/// A project's first direct member: an existing account and one of the
/// roles every new project is seeded with (migration `0013_access`).
#[derive(Debug, Clone, Copy)]
pub struct FirstMember<'a> {
    /// The account.
    pub user: &'a UserId,
    /// Its role.
    pub role_name: &'a str,
}

impl ManageCatalog {
    /// The projects of `scope`, by id.
    pub async fn projects(
        conn: &mut PgConnection,
        scope: &TenantScope,
    ) -> Result<Vec<ProjectRow>, StoreError> {
        Self::projects_among(conn, &scope.project_ids()).await
    }

    /// Filter the sorted scope before taking a page so invisible rows never
    /// consume slots. O(log n + scanned ids) time and O(limit) auxiliary space.
    pub async fn project_page(
        conn: &mut PgConnection,
        scope: &TenantScope,
        allows: impl Fn(&crate::ScopedProject) -> bool,
        after: Option<&ProjectId>,
        limit: std::num::NonZeroU8,
    ) -> Result<Vec<ProjectRow>, StoreError> {
        let ids = page_ids(
            scope.projects(),
            after.map(AsRef::as_ref),
            limit,
            |p| p.id.as_ref(),
            allows,
        );
        Self::projects_among(conn, &ids).await
    }

    /// The stored projects among `projects`, by id: also the data plane's
    /// [`Catalog::projects_in`](crate::Catalog::projects_in), whose callers
    /// authorized the projects already.
    pub(crate) async fn projects_among(
        conn: &mut PgConnection,
        projects: &[&str],
    ) -> Result<Vec<ProjectRow>, StoreError> {
        sqlx::query_as!(
            StoredProject,
            "SELECT p.project_id, p.organization_id, p.display_name, p.features,
                    p.content_mcp_policy, p.created_at
             FROM projects p WHERE p.project_id = ANY($1) ORDER BY p.project_id",
            projects as &[&str],
        )
        .fetch_decoded_all(&mut *conn)
        .await
    }

    /// One project of `scope`; [`StoreError::ProjectNotFound`] when it is
    /// missing or outside the scope.
    pub async fn project(
        conn: &mut PgConnection,
        scope: &TenantScope,
        id: &ProjectId,
    ) -> Result<ProjectRow, StoreError> {
        Self::project_in(conn, &scope.project_ids() as &[&str], id).await
    }

    /// [`project`](Self::project) among `projects`: also the data plane's
    /// [`Catalog::project`](crate::Catalog::project), whose callers
    /// authorized the one project already.
    pub(crate) async fn project_in(
        conn: &mut PgConnection,
        projects: &[&str],
        id: &ProjectId,
    ) -> Result<ProjectRow, StoreError> {
        sqlx::query_as!(
            StoredProject,
            "SELECT p.project_id, p.organization_id, p.display_name, p.features,
                    p.content_mcp_policy, p.created_at
             FROM projects p WHERE p.project_id = ANY($1) AND p.project_id = $2",
            projects as &[&str],
            id.as_ref(),
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(StoreError::ProjectNotFound)?
        .try_into()
    }

    /// Creates `draft` under a fresh random id (8 of `a-z0-9`, retried on
    /// collision, each attempt in a savepoint so a collision leaves
    /// `conn`'s transaction usable), then adds its first member and its
    /// first CORS origin on `conn`, so all commit or roll back with the
    /// caller's transaction;
    /// [`StoreError::OrganizationNotFound`] when the organization is
    /// missing, gone, outside the scope or seen only through a project. A
    /// first member without an account is the database's foreign-key error.
    pub async fn create_project(
        conn: &mut PgConnection,
        scope: &TenantScope,
        draft: &ProjectDraft<'_>,
    ) -> Result<ProjectRow, StoreError> {
        let mut request = CreateProject {
            conn,
            organizations: scope.member_organization_ids(),
            organization: draft.organization,
            display_name: draft.display_name,
        };
        let outcome = with_fresh_id(&mut request, random_id, |request, id| {
            Box::pin(request.insert(id))
        })
        .await?;
        let row = match outcome {
            Ok(Some(row)) => row,
            Ok(None) | Err(Refusal::ParentGone) => return Err(StoreError::OrganizationNotFound),
            Err(Refusal::Taken(error)) => return Err(error.into()),
        };
        if let Some(member) = draft.first_member {
            request.add(&row.project_id, member).await?;
        }
        let row = ProjectRow::try_from(row)?;
        if let Some(first) = draft.first_cors_origin {
            // `scope` was resolved before the project existed; this
            // transaction just made it in one of `scope`'s organizations.
            let created = TenantScope::of_created(&row);
            let (origin, credentials) = (first.origin, first.allow_credentials);
            Self::add_cors_origin(request.conn, &created, &row.id, origin, credentials).await?;
        }
        Ok(row)
    }
}

/// One project creation, as each attempt sees it.
struct CreateProject<'a> {
    conn: &'a mut PgConnection,
    /// `$1`: the organizations the scope holds as a member or more.
    organizations: Vec<&'a str>,
    organization: &'a OrganizationId,
    display_name: &'a str,
}

impl CreateProject<'_> {
    /// Inserts under `id` in a savepoint; `Ok(None)` when the organization
    /// is not one of `organizations`.
    async fn insert(&mut self, id: String) -> Attempt<Option<StoredProject>> {
        let mut savepoint = self.conn.begin().await?;
        let inserted = sqlx::query_as!(
            StoredProject,
            "INSERT INTO projects (project_id, organization_id, display_name)
             SELECT $2, o.organization_id, $4 FROM organizations o
             WHERE o.organization_id = ANY($1) AND o.organization_id = $3
             RETURNING project_id, organization_id, display_name, features,
                       content_mcp_policy, created_at",
            &self.organizations as &[&str],
            &id,
            self.organization.as_str(),
            self.display_name,
        )
        .fetch_optional(&mut *savepoint)
        .await;
        settle(savepoint, inserted).await
    }

    /// Adds `member` to the project just inserted, on the caller's
    /// transaction. Scoped like every statement here: the project must sit
    /// in one of `organizations`, which it does, since the same transaction
    /// just put it there.
    async fn add(&mut self, project: &str, member: FirstMember<'_>) -> Result<(), StoreError> {
        sqlx::query_scalar!(
            "INSERT INTO public.memberships (project_id, user_id, role_name)
             SELECT p.project_id, $3, $4 FROM public.projects p
             WHERE p.organization_id = ANY($1) AND p.project_id = $2
             RETURNING user_id",
            &self.organizations as &[&str],
            project,
            member.user.as_str(),
            member.role_name,
        )
        .fetch_optional(&mut *self.conn)
        .await?
        .map(drop)
        .ok_or(StoreError::ProjectNotFound)
    }
}

#[cfg(test)]
mod tests {
    use sqlx::{Connection, PgConnection, PgPool};

    use super::*;
    use crate::manage::scope::{ScopedOrganization, Visibility};

    /// The retry against the database: the first id is taken, its attempt
    /// rolls back to its savepoint, and the caller's transaction still
    /// commits the project under the next id.
    #[sqlx::test]
    async fn a_collision_leaves_the_callers_transaction_usable(pool: PgPool) {
        sqlx::query(
            "INSERT INTO projects (project_id, organization_id, display_name)
             VALUES ('taken001', 'default', 'T')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mut conn: PgConnection = pool.acquire().await.unwrap().detach();
        let mut tx = conn.begin().await.unwrap();
        let scope = TenantScope {
            instance: true,
            organizations: vec![ScopedOrganization {
                id: "default".parse().unwrap(),
                visibility: Visibility::Instance,
            }],
            projects: Vec::new(),
        };
        let organization = "default".parse().unwrap();
        let mut request = CreateProject {
            conn: &mut tx,
            organizations: scope.member_organization_ids(),
            organization: &organization,
            display_name: "P",
        };
        let mut ids = ["taken001", "fresh001"].into_iter().map(str::to_owned);
        let created = with_fresh_id(
            &mut request,
            || ids.next().unwrap(),
            |request, id| Box::pin(request.insert(id)),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(created.project_id, "fresh001");
        tx.commit().await.unwrap();
        let stored: Vec<String> = sqlx::query_scalar(
            "SELECT project_id FROM projects WHERE project_id LIKE '%001' ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(stored, ["fresh001", "taken001"]);
    }
}
mod access_requests;
mod invitations;
mod inviter;
mod members;
mod overview;
mod writes;

pub use access_requests::{
    AccessRequestCreation, AccessRequestDraft, AccessRequestKind, AccessRequestLock,
    AccessRequestStanding, AccessRequestStatus, StoredAccessRequest,
};
pub use invitations::{InvitationAcceptance, InvitationDraft, InvitationIssue};
pub use inviter::{InvitationInviter, Inviter, LockedInvitation};
pub(super) use members::savepoint_member_write;
pub use members::{LockedMember, MemberRow, MemberWrite};
pub use overview::{
    CappedCount, DatasetActivityRow, MemberCountRow, ProjectStorageRow, WebhookHealthRow,
};
pub use writes::ProjectDeleteBlocker;
