//! The first administrator of a fresh instance (`admin.bootstrap`): one
//! statement sequence, in the caller's audit transaction, that makes an
//! existing active account an instance administrator and an administrator
//! of one organization. Lock order: the account row, against changes of it
//! only (`FOR NO KEY UPDATE`: a disable or delete waits, the key share an
//! organization member insert takes does not, so a member command holding
//! the organization cannot deadlock with a bootstrap waiting for it), the
//! `instance_admins` table (so two bootstraps, or a bootstrap and a grant,
//! never both see "no administrator yet"), the organization row (as
//! organization member changes take it), then the membership. Human
//! review: auth, concurrency.

use liberty_core::{OrganizationId, UserId};
use sqlx::PgConnection;

use super::instance_admins::PrincipalKind;
use crate::error::StoreError;
use crate::{ManageCatalog, TenantScope};

/// What a bootstrap did, or why it did nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceBootstrap {
    /// The account is missing or disabled (or the scope is not the
    /// instance's).
    NoActiveUser,
    /// The organization does not exist.
    NoOrganization,
    /// Another principal administers the instance already: the instance is
    /// bootstrapped, and further administrators are granted explicitly.
    Bootstrapped,
    /// The account administers the instance and the organization now.
    Done {
        /// Whether its instance administration is new.
        granted: bool,
        /// Its organization role before, when it had one.
        previous_role: Option<String>,
    },
}

impl ManageCatalog {
    /// Makes active account `user` an instance administrator and gives it
    /// `role` (the organization's administrator role, named by the caller)
    /// in `organization`, while no other principal administers the
    /// instance. Repeating it for the same account changes nothing more
    /// (`Done { granted: false, previous_role: Some(role) }`).
    pub async fn bootstrap_instance(
        conn: &mut PgConnection,
        scope: &TenantScope,
        (user, organization, role): (&UserId, &OrganizationId, &str),
        actor: &str,
    ) -> Result<InstanceBootstrap, StoreError> {
        if !scope.is_instance() {
            return Ok(InstanceBootstrap::NoActiveUser);
        }
        let active = sqlx::query_scalar!(
            "SELECT user_id FROM public.users
             WHERE user_id = $1 AND disabled_at IS NULL FOR NO KEY UPDATE",
            user.as_str(),
        )
        .fetch_optional(&mut *conn)
        .await?;
        if active.is_none() {
            return Ok(InstanceBootstrap::NoActiveUser);
        }
        let others = another_administrator(conn, user).await?;
        if others {
            return Ok(InstanceBootstrap::Bootstrapped);
        }
        let found = sqlx::query_scalar!(
            "SELECT organization_id FROM public.organizations
             WHERE organization_id = $1 FOR NO KEY UPDATE",
            organization.as_str(),
        )
        .fetch_optional(&mut *conn)
        .await?;
        if found.is_none() {
            return Ok(InstanceBootstrap::NoOrganization);
        }
        let granted = sqlx::query_scalar!(
            "INSERT INTO public.instance_admins (principal_kind, principal_id, granted_by)
             VALUES ($1, $2, $3)
             ON CONFLICT (principal_kind, principal_id) DO NOTHING
             RETURNING principal_id",
            PrincipalKind::User.as_str(),
            user.as_str(),
            actor,
        )
        .fetch_optional(&mut *conn)
        .await?
        .is_some();
        let previous_role = join(conn, (organization, user), role).await?;
        Ok(InstanceBootstrap::Done {
            granted,
            previous_role,
        })
    }
}

/// Whether a principal other than `user` administers the instance. Locks
/// `instance_admins` against concurrent grants until the transaction ends,
/// so two bootstraps of different accounts cannot both see none.
async fn another_administrator(conn: &mut PgConnection, user: &UserId) -> Result<bool, StoreError> {
    sqlx::query!("LOCK TABLE public.instance_admins IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *conn)
        .await?;
    let others = sqlx::query_scalar!(
        r#"SELECT EXISTS(
             SELECT 1 FROM public.instance_admins
             WHERE NOT (principal_kind = $1 AND principal_id = $2)) AS "exists!""#,
        PrincipalKind::User.as_str(),
        user.as_str(),
    )
    .fetch_one(conn)
    .await?;
    Ok(others)
}

/// Gives `user` `role` in `organization` (locked by the caller); answers
/// its role before.
async fn join(
    conn: &mut PgConnection,
    (organization, user): (&OrganizationId, &UserId),
    role: &str,
) -> Result<Option<String>, StoreError> {
    let previous = sqlx::query_scalar!(
        "SELECT role_name FROM public.organization_memberships
         WHERE organization_id = $1 AND user_id = $2 FOR UPDATE",
        organization.as_str(),
        user.as_str(),
    )
    .fetch_optional(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO public.organization_memberships (organization_id, user_id, role_name)
         VALUES ($1, $2, $3)
         ON CONFLICT (organization_id, user_id) DO UPDATE SET role_name = EXCLUDED.role_name",
        organization.as_str(),
        user.as_str(),
        role,
    )
    .execute(conn)
    .await?;
    Ok(previous)
}
