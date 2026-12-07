//! Instance administrators (`public.instance_admins`, migration
//! `0024_access.sql`; task MF2). Human review: auth.

use crate::pool::TrackedPool;
use crate::{ManageCatalog, TenantScope};
use liberty_core::{Timestamp, UserId};
use sqlx::{PgConnection, PgExecutor};
use time::OffsetDateTime;

use crate::access::error::{AccessError, timestamp};
use crate::error::StoreError;
use crate::sqlstate::{constraint_name, is_foreign_key_violation};

/// Whether an instance-admin grant belongs to a user or a robot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrincipalKind {
    /// A human user (`public.users.user_id`).
    User,
    /// A robot token (`public.robots.robot_id`).
    Robot,
}

impl PrincipalKind {
    /// The database text spelling (`user` or `robot`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Robot => "robot",
        }
    }

    fn parse(raw: &str) -> Result<Self, StoreError> {
        match raw {
            "user" => Ok(Self::User),
            "robot" => Ok(Self::Robot),
            _ => Err(StoreError::InvalidStoredValue {
                column: "instance_admins.principal_kind",
                value: raw.to_owned(),
                reason: "expected 'user' or 'robot'".to_owned(),
            }),
        }
    }
}

/// Instance-administrator operations on
/// [`AccessCatalog::instance_admins`](crate::AccessCatalog::instance_admins).
#[derive(Debug, Clone, Copy)]
pub struct InstanceAdmins<'c> {
    pool: &'c TrackedPool,
}

/// A stored row of `public.instance_admins`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredInstanceAdmin {
    /// User or robot.
    pub principal_kind: PrincipalKind,
    /// The user or robot identifier.
    pub principal_id: String,
    /// When instance administration was granted.
    pub granted_at: Timestamp,
    /// Actor that granted it.
    pub granted_by: String,
}

pub(in crate::access) struct InstanceAdminRow {
    principal_kind: String,
    principal_id: String,
    granted_at: OffsetDateTime,
    granted_by: String,
}

fn decode_row(row: InstanceAdminRow) -> Result<StoredInstanceAdmin, StoreError> {
    Ok(StoredInstanceAdmin {
        principal_kind: PrincipalKind::parse(&row.principal_kind)?,
        principal_id: row.principal_id,
        granted_at: timestamp("instance_admins.granted_at", row.granted_at)?,
        granted_by: row.granted_by,
    })
}

impl<'c> InstanceAdmins<'c> {
    pub(crate) fn new(pool: &'c TrackedPool) -> Self {
        Self { pool }
    }

    /// Grants instance-administrator standing to `(kind, principal_id)`
    /// idempotently (preserving the original grant timestamp and grantor if
    /// already granted). Returns [`AccessError::UserNotFound`] or
    /// [`AccessError::RobotNotFound`] when the target principal does not exist.
    pub async fn grant(
        &self,
        kind: PrincipalKind,
        principal_id: &str,
        granted_by: &str,
    ) -> Result<StoredInstanceAdmin, AccessError> {
        let row = insert_grant(self.pool, kind, principal_id, granted_by)
            .await
            .map_err(|error| map_grant_error(error, principal_id))?;
        Ok(decode_row(row)?)
    }

    /// Revokes instance-administrator standing from `(kind, principal_id)`;
    /// returns whether a grant existed and was removed.
    pub async fn revoke(
        &self,
        kind: PrincipalKind,
        principal_id: &str,
    ) -> Result<bool, StoreError> {
        delete_grant(self.pool, kind, principal_id).await
    }

    /// Whether `(kind, principal_id)` currently holds instance-admin standing.
    pub async fn is_admin(
        &self,
        kind: PrincipalKind,
        principal_id: &str,
    ) -> Result<bool, StoreError> {
        let found = sqlx::query_scalar!(
            r#"SELECT EXISTS(
                 SELECT 1 FROM public.instance_admins
                 WHERE principal_kind = $1 AND principal_id = $2
               ) AS "exists!""#,
            kind.as_str(),
            principal_id,
        )
        .fetch_one(self.pool)
        .await?;
        Ok(found)
    }

    /// Whether at least one instance administrator exists (used by
    /// `liberty admin bootstrap`).
    pub async fn any_exists(&self) -> Result<bool, StoreError> {
        let found = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM public.instance_admins) AS "exists!""#,
        )
        .fetch_one(self.pool)
        .await?;
        Ok(found)
    }

    /// Lists all instance administrators ordered by kind and id.
    pub async fn list(&self) -> Result<Vec<StoredInstanceAdmin>, StoreError> {
        let rows = sqlx::query_as!(
            InstanceAdminRow,
            "SELECT principal_kind, principal_id, granted_at, granted_by
             FROM public.instance_admins
             ORDER BY principal_kind, principal_id",
        )
        .fetch_all(self.pool)
        .await?;
        rows.into_iter().map(decode_row).collect()
    }
}

pub(in crate::access) async fn insert_grant<'e>(
    executor: impl PgExecutor<'e>,
    kind: PrincipalKind,
    principal_id: &str,
    granted_by: &str,
) -> Result<InstanceAdminRow, sqlx::Error> {
    sqlx::query_as!(
        InstanceAdminRow,
        "INSERT INTO public.instance_admins (principal_kind, principal_id, granted_by)
             VALUES ($1, $2, $3)
             ON CONFLICT (principal_kind, principal_id)
             DO UPDATE SET granted_by = public.instance_admins.granted_by
             RETURNING principal_kind, principal_id, granted_at, granted_by",
        kind.as_str(),
        principal_id,
        granted_by,
    )
    .fetch_one(executor)
    .await
}

async fn delete_grant<'e>(
    executor: impl PgExecutor<'e>,
    kind: PrincipalKind,
    principal_id: &str,
) -> Result<bool, StoreError> {
    // A prior invitation must never restore a revoked administrator.
    // Grantor invitations cascade via the foreign key.
    let deleted = sqlx::query_scalar!(
        "WITH revoked AS (
             DELETE FROM public.instance_admins
              WHERE principal_kind = $1 AND principal_id = $2
              RETURNING principal_id, principal_kind),
         canceled AS (
             DELETE FROM public.instance_admin_invitations i USING revoked r
              WHERE r.principal_kind = $3 AND i.existing_user = r.principal_id)
         SELECT principal_id FROM revoked",
        kind.as_str(),
        principal_id,
        PrincipalKind::User.as_str(),
    )
    .fetch_optional(executor)
    .await?;
    Ok(deleted.is_some())
}

/// Result of granting a local account instance standing. A repeated grant
/// preserves both the grantor and the original timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanAdminGrant {
    /// Missing, disabled, or outside the caller's authority.
    NoActiveUser,
    /// Newly granted.
    Granted,
    /// Already held.
    Existing,
}

impl ManageCatalog {
    /// Grant in the caller's audit transaction. The account lock serializes
    /// simultaneous grants and disable. Check for an existing grant in a
    /// fresh statement after taking the lock to observe any preceding grant.
    pub async fn grant_user_admin(
        conn: &mut PgConnection,
        scope: &TenantScope,
        user: &UserId,
        actor: &str,
    ) -> Result<HumanAdminGrant, StoreError> {
        if !scope.is_instance() {
            return Ok(HumanAdminGrant::NoActiveUser);
        }
        let active = sqlx::query_scalar!(
            "SELECT user_id FROM public.users
             WHERE user_id = $1 AND disabled_at IS NULL FOR UPDATE",
            user.as_str(),
        )
        .fetch_optional(&mut *conn)
        .await?;
        if active.is_none() {
            return Ok(HumanAdminGrant::NoActiveUser);
        }
        if Self::lock_user_admin(conn, scope, user).await?.is_some() {
            return Ok(HumanAdminGrant::Existing);
        }
        insert_grant(conn, PrincipalKind::User, user.as_str(), actor).await?;
        Ok(HumanAdminGrant::Granted)
    }

    /// Lock the exact human grant until confirmation, deletion and audit
    /// commit together. Identify it by its creation time in Unix microseconds.
    /// Disabled users can still have their standing explicitly removed.
    pub async fn lock_user_admin(
        conn: &mut PgConnection,
        scope: &TenantScope,
        user: &UserId,
    ) -> Result<Option<i64>, StoreError> {
        if !scope.is_instance() {
            return Ok(None);
        }
        Ok(sqlx::query_scalar!(
            r#"SELECT (EXTRACT(EPOCH FROM granted_at) * 1000000)::bigint AS "micros!"
               FROM public.instance_admins
               WHERE principal_kind = $1 AND principal_id = $2 FOR UPDATE"#,
            PrincipalKind::User.as_str(),
            user.as_str(),
        )
        .fetch_optional(conn)
        .await?)
    }

    /// Remove only this user's grant, leaving project and organization roles alone.
    pub async fn revoke_user_admin(
        conn: &mut PgConnection,
        scope: &TenantScope,
        user: &UserId,
    ) -> Result<bool, StoreError> {
        if !scope.is_instance() {
            return Ok(false);
        }
        delete_grant(conn, PrincipalKind::User, user.as_str()).await
    }
}

fn map_grant_error(error: sqlx::Error, principal_id: &str) -> AccessError {
    if is_foreign_key_violation(&error) {
        match constraint_name(&error) {
            Some("instance_admins_user_fkey") => {
                if let Ok(user) = principal_id.parse() {
                    return AccessError::UserNotFound(user);
                }
            }
            Some("instance_admins_robot_fkey") => {
                if let Ok(robot) = principal_id.parse() {
                    return AccessError::RobotNotFound(robot);
                }
            }
            _ => {}
        }
    }
    AccessError::from(error)
}
