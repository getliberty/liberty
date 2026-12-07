//! Account-scoped session invalidation. The operator's management
//! transaction holds the account lock through the audit insert.
//! Human review required for session issuance and revocation ordering.

use liberty_core::UserId;
use sqlx::{PgConnection, PgExecutor};

use crate::{ManageCatalog, StoreError, TenantScope};

impl ManageCatalog {
    /// Lock even a disabled account. Issuing a session takes a conflicting
    /// lock through its foreign key. The following update sees earlier
    /// commits under READ COMMITTED. Later sign-ins remain possible.
    pub async fn lock_session_owner(
        conn: &mut PgConnection,
        scope: &TenantScope,
        user: &UserId,
    ) -> Result<Option<i64>, StoreError> {
        if !scope.is_instance() {
            return Ok(None);
        }
        Ok(sqlx::query_scalar!(
            r#"SELECT (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS "micros!"
               FROM public.users WHERE user_id = $1 FOR UPDATE"#,
            user.as_str(),
        )
        .fetch_optional(conn)
        .await?)
    }

    /// Revoke the locked account's Studio and Console sessions in the
    /// caller's audit transaction. No project-scoped operation can do this.
    pub async fn revoke_user_sessions(
        conn: &mut PgConnection,
        scope: &TenantScope,
        user: &UserId,
    ) -> Result<u64, StoreError> {
        if !scope.is_instance() {
            return Err(StoreError::Invariant(
                "session revocation requires instance scope",
            ));
        }
        revoke_others(conn, user, None).await
    }
}

pub(in crate::access) async fn revoke_others<'e>(
    executor: impl PgExecutor<'e>,
    user: &UserId,
    keep: Option<uuid::Uuid>,
) -> Result<u64, StoreError> {
    let result = sqlx::query!(
        "UPDATE public.sessions
             SET revoked_at = now()
             WHERE user_id = $1 AND revoked_at IS NULL AND session_id IS DISTINCT FROM $2",
        user.as_str(),
        keep,
    )
    .execute(executor)
    .await?;
    Ok(result.rows_affected())
}
