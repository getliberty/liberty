//! Human memberships of an organization in the scope
//! (`organization_memberships`): read a page, and change one (`org_member.*`:
//! add, set its role, remove). The project member statements' lock order,
//! one level up: a change locks the organization row first
//! ([`ManageCatalog::lock_organization_member`]), then the membership, then
//! the role's holders, so changes to one organization's members run one at
//! a time and "one administrator stays" sees every change committed before
//! it. Only organizations the scope holds as a member or more are targets
//! (`TenantScope::member_organization_ids`). Robots are never members here
//! (`robot_memberships`).
//! Human review required for tenant scope and the lock order.

use std::num::NonZeroU8;

use liberty_core::{OrganizationId, UserId};
use sqlx::PgConnection;

use crate::catalog::decode;
use crate::error::StoreError;
use crate::manage::projects::savepoint_member_write;
use crate::manage::{LockedMember, ManageCatalog, MemberRow, MemberWrite, TenantScope};
use crate::pool::ScalarQueryExt as _;

/// `$1` of a statement on `organization`'s members or row: the organization
/// alone when the scope holds it as a member or more.
pub(super) fn target<'a>(
    scope: &'a TenantScope,
    organization: &OrganizationId,
) -> Result<[&'a str; 1], StoreError> {
    scope
        .organization(organization)
        .filter(|scoped| scoped.is_target())
        .map(|scoped| [scoped.id.as_str()])
        .ok_or(StoreError::OrganizationNotFound)
}

impl ManageCatalog {
    /// One page of `organization`'s human members and their roles, by user
    /// id (`organization_memberships_pkey`, plus a profile lookup per result).
    pub async fn organization_member_page(
        conn: &mut PgConnection,
        scope: &TenantScope,
        organization: &OrganizationId,
        after: Option<&UserId>,
        limit: NonZeroU8,
    ) -> Result<Vec<MemberRow>, StoreError> {
        let ids = target(scope, organization)?;
        let rows = sqlx::query!(
            r#"SELECT m.user_id, m.role_name, u.name, u.email
               FROM public.organization_memberships m
               JOIN public.users u ON u.user_id = m.user_id
               WHERE m.organization_id = ANY($1) AND m.organization_id = $2
                 AND m.user_id > COALESCE($3::text, '')
               ORDER BY m.user_id LIMIT $4"#,
            &ids as &[&str],
            organization.as_str(),
            after.map(UserId::as_str),
            i64::from(limit.get()),
        )
        .fetch_all(conn)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(MemberRow {
                    user_id: decode("organization_memberships.user_id", row.user_id)?,
                    role_name: row.role_name,
                    name: row.name,
                    email: row.email,
                })
            })
            .collect()
    }

    /// Locks `organization` against other member changes, then `user`'s
    /// membership of it, until the transaction ends. `None` when the user is
    /// not a member; [`StoreError::OrganizationNotFound`] when the scope does
    /// not hold the organization as a target. Every member change calls this
    /// first.
    pub async fn lock_organization_member(
        conn: &mut PgConnection,
        scope: &TenantScope,
        organization: &OrganizationId,
        user: &UserId,
    ) -> Result<Option<LockedMember>, StoreError> {
        let ids = target(scope, organization)?;
        sqlx::query_scalar!(
            "SELECT o.organization_id FROM public.organizations o
             WHERE o.organization_id = ANY($1) AND o.organization_id = $2
             FOR NO KEY UPDATE OF o",
            &ids as &[&str],
            organization.as_str(),
        )
        .fetch_optional(&mut *conn)
        .await?
        // The organization went away since the scope was resolved.
        .ok_or(StoreError::OrganizationNotFound)?;
        let row = sqlx::query!(
            r#"SELECT m.role_name,
                      (EXTRACT(EPOCH FROM m.created_at) * 1000000)::bigint AS "micros!"
               FROM public.organization_memberships m
               WHERE m.organization_id = ANY($1) AND m.organization_id = $2 AND m.user_id = $3
               FOR UPDATE OF m"#,
            &ids as &[&str],
            organization.as_str(),
            user.as_str(),
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|row| LockedMember {
            role_name: row.role_name,
            created_at: row.micros,
        }))
    }

    /// How many members of `organization` with an enabled account hold
    /// `role_name`, each locked until the transaction ends: a disabled
    /// account cannot sign in to use the role. Call after
    /// [`lock_organization_member`](Self::lock_organization_member).
    pub async fn lock_organization_role_holders(
        conn: &mut PgConnection,
        scope: &TenantScope,
        organization: &OrganizationId,
        role_name: &str,
    ) -> Result<u64, StoreError> {
        let ids = target(scope, organization)?;
        let holders = sqlx::query_scalar!(
            r#"WITH holders AS MATERIALIZED (
                 SELECT m.user_id FROM public.organization_memberships m
                 JOIN public.users u ON u.user_id = m.user_id AND u.disabled_at IS NULL
                 WHERE m.organization_id = ANY($1) AND m.organization_id = $2 AND m.role_name = $3
                 ORDER BY m.user_id
                 FOR UPDATE OF m)
               SELECT count(*) AS "count!" FROM holders"#,
            &ids as &[&str],
            organization.as_str(),
            role_name,
        )
        .fetch_one(conn)
        .await?;
        u64::try_from(holders).map_err(|error| StoreError::InvalidStoredValue {
            column: "count(organization_memberships)",
            value: holders.to_string(),
            reason: error.to_string(),
        })
    }

    /// Sets member `user`'s role in `organization` to `role_name`
    /// ([`MemberWrite::Missing`]: not a member).
    pub async fn set_organization_member_role(
        conn: &mut PgConnection,
        scope: &TenantScope,
        (organization, user): (&OrganizationId, &UserId),
        role_name: &str,
    ) -> Result<MemberWrite, StoreError> {
        let ids = target(scope, organization)?;
        let changed = sqlx::query_scalar!(
            "UPDATE public.organization_memberships m SET role_name = $4
             WHERE m.organization_id = ANY($1) AND m.organization_id = $2 AND m.user_id = $3
             RETURNING m.user_id",
            &ids as &[&str],
            organization.as_str(),
            user.as_str(),
            role_name,
        )
        .fetch_exists(conn)
        .await?;
        Ok(if changed {
            MemberWrite::Written
        } else {
            MemberWrite::Missing
        })
    }

    /// Adds account `user` to `organization` with `role_name`
    /// ([`MemberWrite::Missing`]: no such account). A refusal rolls back
    /// only this statement (a savepoint); a membership added since
    /// [`lock_organization_member`](Self::lock_organization_member) is the
    /// store's error.
    pub async fn add_organization_member(
        conn: &mut PgConnection,
        scope: &TenantScope,
        (organization, user): (&OrganizationId, &UserId),
        role_name: &str,
    ) -> Result<MemberWrite, StoreError> {
        let ids = target(scope, organization)?;
        savepoint_member_write(conn, async |savepoint| {
            sqlx::query_scalar!(
                "INSERT INTO public.organization_memberships (organization_id, user_id, role_name)
                 SELECT o.organization_id, u.user_id, $4
                 FROM public.organizations o
                 JOIN public.users u ON u.user_id = $3
                 WHERE o.organization_id = ANY($1) AND o.organization_id = $2
                 RETURNING user_id",
                &ids as &[&str],
                organization.as_str(),
                user.as_str(),
                role_name,
            )
            .fetch_optional(savepoint)
            .await
        })
        .await
    }

    /// Removes member `user` from `organization`; `false` when it is not
    /// one.
    pub async fn remove_organization_member(
        conn: &mut PgConnection,
        scope: &TenantScope,
        organization: &OrganizationId,
        user: &UserId,
    ) -> Result<bool, StoreError> {
        let ids = target(scope, organization)?;
        sqlx::query_scalar!(
            "DELETE FROM public.organization_memberships m
             WHERE m.organization_id = ANY($1) AND m.organization_id = $2 AND m.user_id = $3
             RETURNING m.user_id",
            &ids as &[&str],
            organization.as_str(),
            user.as_str(),
        )
        .fetch_exists(conn)
        .await
    }
}
