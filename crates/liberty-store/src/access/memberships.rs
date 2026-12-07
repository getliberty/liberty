//! Project memberships (`public.memberships`, migration `0013_access.sql`;
//! M5 Task A1). Keyed by [`UserId`] (audit R2-8). Human review: auth.

use crate::pool::{MapQueryExt as _, ScalarQueryExt as _, TrackedPool};
use liberty_core::{ProjectId, Timestamp, UserId};
use time::OffsetDateTime;

use super::error::{AccessError, decode_scoped_membership};
use crate::error::StoreError;
use crate::sqlstate::{constraint_name, is_foreign_key_violation};

/// Project membership operations on
/// [`AccessCatalog::memberships`](super::AccessCatalog::memberships).
#[derive(Debug, Clone, Copy)]
pub struct Memberships<'c> {
    pool: &'c TrackedPool,
}

/// A user's role in one project (`public.memberships`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMembership {
    /// The project.
    pub project: ProjectId,
    /// The member user.
    pub user: UserId,
    /// The role held in `project` (`public.roles.role_name`).
    pub role_name: String,
    /// When the membership was created.
    pub created_at: Timestamp,
}

struct MembershipRow {
    project_id: String,
    user_id: String,
    role_name: String,
    created_at: OffsetDateTime,
}

impl TryFrom<MembershipRow> for StoredMembership {
    type Error = StoreError;

    fn try_from(row: MembershipRow) -> Result<Self, StoreError> {
        let (project, user, created_at) = decode_scoped_membership(
            ("memberships.project_id", row.project_id),
            ("memberships.user_id", row.user_id),
            ("memberships.created_at", row.created_at),
        )?;
        Ok(Self {
            project,
            user,
            role_name: row.role_name,
            created_at,
        })
    }
}

impl<'c> Memberships<'c> {
    pub(crate) fn new(pool: &'c TrackedPool) -> Self {
        Self { pool }
    }

    /// Adds or updates `user`'s role in `project`. Returns
    /// [`AccessError::UserNotFound`] if `user` does not exist or
    /// [`AccessError::RoleNotFound`] if `(project, role_name)` does not exist.
    /// Locks the project before the membership, as member commands do
    /// (`liberty_sql.lock_access_projects`, migration 0116), so the two
    /// cannot deadlock.
    pub async fn upsert(
        &self,
        project: &ProjectId,
        user: &UserId,
        role_name: &str,
    ) -> Result<StoredMembership, AccessError> {
        let row = sqlx::query_as!(
            MembershipRow,
            "WITH locked AS (SELECT liberty_sql.lock_access_projects(ARRAY[$1], '{}'))
             INSERT INTO public.memberships (project_id, user_id, role_name)
             SELECT $1, $2, $3 FROM locked
             ON CONFLICT (project_id, user_id)
             DO UPDATE SET role_name = EXCLUDED.role_name
             RETURNING project_id, user_id, role_name, created_at",
            project.as_str(),
            user.as_str(),
            role_name,
        )
        .fetch_one(self.pool)
        .await
        .map_err(|error| map_upsert_error(error, project, user, role_name))?;
        Ok(StoredMembership::try_from(row)?)
    }

    /// Looks up `user`'s membership in `project` (`memberships_pkey`).
    pub async fn find(
        &self,
        project: &ProjectId,
        user: &UserId,
    ) -> Result<Option<StoredMembership>, StoreError> {
        sqlx::query_as!(
            MembershipRow,
            "SELECT project_id, user_id, role_name, created_at
             FROM public.memberships
             WHERE project_id = $1 AND user_id = $2",
            project.as_str(),
            user.as_str(),
        )
        .fetch_decoded_optional(self.pool)
        .await
    }

    /// Lists every membership in `project`, ordered by `user_id`.
    pub async fn list_for_project(
        &self,
        project: &ProjectId,
    ) -> Result<Vec<StoredMembership>, StoreError> {
        self.list_for_projects(std::slice::from_ref(project)).await
    }

    /// Lists every membership in any of `projects` in one statement (an
    /// index leading with `project_id`), ordered by `project_id`, then
    /// `user_id`.
    pub async fn list_for_projects(
        &self,
        projects: &[ProjectId],
    ) -> Result<Vec<StoredMembership>, StoreError> {
        let ids: Vec<&str> = projects.iter().map(ProjectId::as_str).collect();
        sqlx::query_file_as!(
            MembershipRow,
            "src/access/memberships_in.sql",
            &ids as &[&str],
        )
        .fetch_decoded_all(self.pool)
        .await
    }

    /// Lists every project membership held by `user`, ordered by `project_id`
    /// (`memberships_user` index).
    pub async fn list_for_user(&self, user: &UserId) -> Result<Vec<StoredMembership>, StoreError> {
        sqlx::query_as!(
            MembershipRow,
            "SELECT project_id, user_id, role_name, created_at
             FROM public.memberships
             WHERE user_id = $1
             ORDER BY project_id",
            user.as_str(),
        )
        .fetch_decoded_all(self.pool)
        .await
    }

    /// Removes `user` from `project`; returns whether a row was deleted.
    /// Locks the project first, as [`Self::upsert`] does.
    pub async fn remove(&self, project: &ProjectId, user: &UserId) -> Result<bool, StoreError> {
        sqlx::query_scalar!(
            "WITH locked AS (SELECT liberty_sql.lock_access_projects(ARRAY[$1], '{}'))
             DELETE FROM public.memberships m USING locked
             WHERE m.project_id = $1 AND m.user_id = $2
             RETURNING m.user_id",
            project.as_str(),
            user.as_str(),
        )
        .fetch_exists(self.pool)
        .await
    }
}

fn map_upsert_error(
    error: sqlx::Error,
    project: &ProjectId,
    user: &UserId,
    role_name: &str,
) -> AccessError {
    if is_foreign_key_violation(&error) {
        match constraint_name(&error) {
            Some("memberships_user_id_fkey") => return AccessError::UserNotFound(user.clone()),
            Some("memberships_project_id_role_name_fkey") => {
                return AccessError::RoleNotFound {
                    project: project.clone(),
                    role_name: role_name.to_owned(),
                };
            }
            _ => {}
        }
    }
    AccessError::from(error)
}
