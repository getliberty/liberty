//! Instance-only directory of human accounts. Passwords and authentication
//! material never enter this query. Human review required for account privacy.

use std::num::NonZeroU8;

use liberty_core::{Timestamp, UserId};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::access::error::timestamp;
use crate::catalog::decode;
use crate::{ManageCatalog, PrincipalKind, StoreError, TenantScope};

/// Profile and direct membership totals from a single database snapshot.
pub struct DirectoryUser {
    /// Stable account identifier and page cursor.
    pub user_id: UserId,
    /// Display name.
    pub name: String,
    /// Account address.
    pub email: String,
    /// Account creation time.
    pub created_at: Timestamp,
    /// Time of deactivation, absent while active.
    pub disabled_at: Option<Timestamp>,
    /// Current human administrator grant time, if any.
    pub granted_at: Option<Timestamp>,
    /// Actor responsible for that grant.
    pub granted_by: Option<String>,
    /// Number of direct organization memberships.
    pub organization_count: i64,
    /// Number of direct project memberships.
    pub project_count: i64,
}

struct Row {
    user_id: String,
    name: String,
    email: String,
    created_at: OffsetDateTime,
    disabled_at: Option<OffsetDateTime>,
    granted_at: Option<OffsetDateTime>,
    granted_by: Option<String>,
    organization_count: i64,
    project_count: i64,
}

impl TryFrom<Row> for DirectoryUser {
    type Error = StoreError;

    fn try_from(row: Row) -> Result<Self, StoreError> {
        Ok(Self {
            user_id: decode("users.user_id", row.user_id)?,
            name: row.name,
            email: row.email,
            created_at: timestamp("users.created_at", row.created_at)?,
            disabled_at: row
                .disabled_at
                .map(|at| timestamp("users.disabled_at", at))
                .transpose()?,
            granted_at: row
                .granted_at
                .map(|at| timestamp("instance_admins.granted_at", at))
                .transpose()?,
            granted_by: row.granted_by,
            organization_count: row.organization_count,
            project_count: row.project_count,
        })
    }
}

impl ManageCatalog {
    /// One keyset page of users, optionally filtered by literal substring.
    /// Search can scan all remaining users. Memory is O(page size), and
    /// membership lookups use indexed user IDs only for returned rows.
    pub async fn user_page(
        conn: &mut PgConnection,
        scope: &TenantScope,
        after: Option<&UserId>,
        admins_only: bool,
        search: Option<&str>,
        limit: NonZeroU8,
    ) -> Result<Vec<DirectoryUser>, StoreError> {
        if !scope.is_instance() {
            return Err(StoreError::Invariant("user_page requires instance scope"));
        }
        let rows = sqlx::query_file_as!(
            Row,
            "src/access/users/directory.sql",
            PrincipalKind::User.as_str(),
            after.map_or("", UserId::as_str),
            admins_only,
            search,
            i64::from(limit.get()),
        )
        .fetch_all(conn)
        .await?;
        rows.into_iter().map(DirectoryUser::try_from).collect()
    }
}

impl ManageCatalog {
    /// Rename an account and return its previous display name for the
    /// caller's audit transaction. Never changes the login identifier.
    pub async fn rename_user(
        conn: &mut PgConnection,
        scope: &TenantScope,
        user: &UserId,
        name: &str,
    ) -> Result<Option<String>, StoreError> {
        if !scope.is_instance() {
            return Ok(None);
        }
        Ok(sqlx::query_scalar!(
            r#"UPDATE public.users SET name = $2 WHERE user_id = $1 RETURNING old.name AS "name!""#,
            user.as_str(),
            name
        )
        .fetch_optional(conn)
        .await?)
    }
}
