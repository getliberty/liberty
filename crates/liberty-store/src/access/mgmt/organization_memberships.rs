//! Organization memberships (`public.organization_memberships`, migration
//! `0024_access.sql`; task MF2). Human review: auth.

use crate::pool::{MapQueryExt as _, ScalarQueryExt as _, TrackedPool};
use liberty_core::{OrganizationId, Timestamp, UserId};
use time::OffsetDateTime;

use crate::access::error::{AccessError, decode_scoped_membership};
use crate::error::StoreError;
use crate::sqlstate::{constraint_name, is_foreign_key_violation};

/// Organization membership operations on
/// [`AccessCatalog::organization_memberships`](crate::AccessCatalog::organization_memberships).
#[derive(Debug, Clone, Copy)]
pub struct OrganizationMemberships<'c> {
    pool: &'c TrackedPool,
}

/// A user's role in one organization (`public.organization_memberships`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOrganizationMembership {
    /// The organization.
    pub organization: OrganizationId,
    /// The member user.
    pub user: UserId,
    /// The role held in `organization` (`administrator`, `member`, …).
    pub role_name: String,
    /// When the membership was created.
    pub created_at: Timestamp,
}

struct OrgMembershipRow {
    organization_id: String,
    user_id: String,
    role_name: String,
    created_at: OffsetDateTime,
}

impl TryFrom<OrgMembershipRow> for StoredOrganizationMembership {
    type Error = StoreError;

    fn try_from(row: OrgMembershipRow) -> Result<Self, StoreError> {
        let (organization, user, created_at) = decode_scoped_membership(
            (
                "organization_memberships.organization_id",
                row.organization_id,
            ),
            ("organization_memberships.user_id", row.user_id),
            ("organization_memberships.created_at", row.created_at),
        )?;
        Ok(Self {
            organization,
            user,
            role_name: row.role_name,
            created_at,
        })
    }
}

impl<'c> OrganizationMemberships<'c> {
    pub(crate) fn new(pool: &'c TrackedPool) -> Self {
        Self { pool }
    }

    /// Adds or updates `user`'s role in `organization`. Returns
    /// [`AccessError::OrganizationNotFound`] or [`AccessError::UserNotFound`]
    /// when either referenced entity is missing.
    pub async fn upsert(
        &self,
        organization: &OrganizationId,
        user: &UserId,
        role_name: &str,
    ) -> Result<StoredOrganizationMembership, AccessError> {
        let row = sqlx::query_as!(
            OrgMembershipRow,
            "INSERT INTO public.organization_memberships (organization_id, user_id, role_name)
             VALUES ($1, $2, $3)
             ON CONFLICT (organization_id, user_id)
             DO UPDATE SET role_name = EXCLUDED.role_name
             RETURNING organization_id, user_id, role_name, created_at",
            organization.as_str(),
            user.as_str(),
            role_name,
        )
        .fetch_one(self.pool)
        .await
        .map_err(|error| map_upsert_error(error, organization, user))?;
        Ok(StoredOrganizationMembership::try_from(row)?)
    }

    /// Looks up `user`'s membership in `organization` (`organization_memberships_pkey`).
    pub async fn find(
        &self,
        organization: &OrganizationId,
        user: &UserId,
    ) -> Result<Option<StoredOrganizationMembership>, StoreError> {
        sqlx::query_as!(
            OrgMembershipRow,
            "SELECT organization_id, user_id, role_name, created_at
             FROM public.organization_memberships
             WHERE organization_id = $1 AND user_id = $2",
            organization.as_str(),
            user.as_str(),
        )
        .fetch_decoded_optional(self.pool)
        .await
    }

    /// Lists every membership in `organization`, ordered by `user_id`.
    pub async fn list_for_organization(
        &self,
        organization: &OrganizationId,
    ) -> Result<Vec<StoredOrganizationMembership>, StoreError> {
        sqlx::query_as!(
            OrgMembershipRow,
            "SELECT organization_id, user_id, role_name, created_at
             FROM public.organization_memberships
             WHERE organization_id = $1
             ORDER BY user_id",
            organization.as_str(),
        )
        .fetch_decoded_all(self.pool)
        .await
    }

    /// Lists every organization membership held by `user`, ordered by
    /// `organization_id` (`organization_memberships_user` index).
    pub async fn list_for_user(
        &self,
        user: &UserId,
    ) -> Result<Vec<StoredOrganizationMembership>, StoreError> {
        sqlx::query_as!(
            OrgMembershipRow,
            "SELECT organization_id, user_id, role_name, created_at
             FROM public.organization_memberships
             WHERE user_id = $1
             ORDER BY organization_id",
            user.as_str(),
        )
        .fetch_decoded_all(self.pool)
        .await
    }

    /// Removes `user` from `organization`; returns whether a row was deleted.
    pub async fn remove(
        &self,
        organization: &OrganizationId,
        user: &UserId,
    ) -> Result<bool, StoreError> {
        sqlx::query_scalar!(
            "DELETE FROM public.organization_memberships
             WHERE organization_id = $1 AND user_id = $2
             RETURNING user_id",
            organization.as_str(),
            user.as_str(),
        )
        .fetch_exists(self.pool)
        .await
    }
}

fn map_upsert_error(
    error: sqlx::Error,
    organization: &OrganizationId,
    user: &UserId,
) -> AccessError {
    if is_foreign_key_violation(&error) {
        match constraint_name(&error) {
            Some("organization_memberships_organization_id_fkey") => {
                return AccessError::OrganizationNotFound(organization.clone());
            }
            Some("organization_memberships_user_id_fkey") => {
                return AccessError::UserNotFound(user.clone());
            }
            _ => {}
        }
    }
    AccessError::from(error)
}
