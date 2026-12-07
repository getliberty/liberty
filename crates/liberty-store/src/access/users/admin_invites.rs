//! Single-use invitations for human instance administrators. The grantor's
//! standing is a cascading foreign key. Check and lock both active accounts
//! before consuming the digest. Human review: authorization and lock order.

use std::time::Duration;

use liberty_core::{EmailAddress, InviteId, Timestamp, UserId};
use sqlx::{Connection, PgConnection};
use time::OffsetDateTime;

use super::{NewUser, insert_user};
use crate::access::error::timestamp;
use crate::access::mgmt::insert_grant;
use crate::catalog::decode;
use crate::manage::{Refusal, settle};
use crate::{ManageCatalog, PrincipalKind, StoreError, TenantScope};

/// A fresh, validated administrator invitation. Never log the digest.
pub struct AdminInviteDraft<'a> {
    /// Identifier used in the audit trail.
    pub id: &'a InviteId,
    /// Address to bind to one account.
    pub email: &'a str,
    /// Active human administrator.
    pub invited_by: &'a UserId,
    /// Only the digest reaches PostgreSQL.
    pub code_sha256: &'a [u8; 32],
    /// Lifetime measured by the database.
    pub valid_for: Duration,
}

/// Public metadata available to the invitation holder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAdminInvite {
    /// Identifier used in the audit trail.
    pub id: InviteId,
    /// Address recorded at issuance.
    pub email: String,
    /// Human grantor.
    pub invited_by: UserId,
    /// Account bound at issuance, or registration required.
    pub existing_user: Option<UserId>,
    /// Exclusive upper time bound.
    pub expires_at: Timestamp,
}

/// The verified account or registration presented by the holder.
#[derive(Debug, Clone, Copy)]
pub enum AdminInviteAccount<'a> {
    /// Authenticated account and the newly minted session, if any.
    Existing(&'a UserId, Option<uuid::Uuid>),
    /// Account and password to provision in the same transaction.
    New(NewUser<'a>),
}

struct Row {
    invite_id: String,
    email: String,
    invited_by: String,
    existing_user: Option<String>,
    expires_at: OffsetDateTime,
}

impl TryFrom<Row> for PendingAdminInvite {
    type Error = StoreError;

    fn try_from(row: Row) -> Result<Self, StoreError> {
        Ok(Self {
            id: decode("instance_admin_invitations.invite_id", row.invite_id)?,
            email: row.email,
            invited_by: decode("instance_admin_invitations.invited_by", row.invited_by)?,
            existing_user: row
                .existing_user
                .map(|id| decode("instance_admin_invitations.existing_user", id))
                .transpose()?,
            expires_at: timestamp("instance_admin_invitations.expires_at", row.expires_at)?,
        })
    }
}

/// A concurrent disable or revoke must wait for the caller's audit commit.
/// Revoke deletes pending invitations, including across a later re-grant.
async fn active_admin(conn: &mut PgConnection, actor: &UserId) -> Result<bool, StoreError> {
    Ok(sqlx::query_scalar!(
        "SELECT a.principal_id FROM public.instance_admins a
         JOIN public.users u ON a.principal_id = u.user_id
         WHERE a.principal_kind = $1 AND a.principal_id = $2 AND u.disabled_at IS NULL
         FOR SHARE OF u, a",
        PrincipalKind::User.as_str(),
        actor.as_str()
    )
    .fetch_optional(conn)
    .await?
    .is_some())
}

impl ManageCatalog {
    /// Replace the previous invitation to the same address. Refuse disabled
    /// accounts, existing administrators and inactive grantors.
    pub async fn issue_admin_invite(
        conn: &mut PgConnection,
        scope: &TenantScope,
        draft: AdminInviteDraft<'_>,
    ) -> Result<Option<PendingAdminInvite>, StoreError> {
        if !scope.is_instance()
            || EmailAddress::check(draft.email).is_err()
            || !active_admin(conn, draft.invited_by).await?
        {
            return Ok(None);
        }
        let row = sqlx::query_as!(Row,
            r#"INSERT INTO public.instance_admin_invitations
                (invite_id, email, invited_by, existing_user, code_sha256, expires_at)
               SELECT $1, $2, $3, u.user_id, $4, clock_timestamp() + make_interval(secs => $5)
               FROM (VALUES (lower($2::text COLLATE "C"))) AS target(address)
               LEFT JOIN public.users u ON lower(u.email) = target.address
               LEFT JOIN public.instance_admins a ON a.principal_id = u.user_id AND a.principal_kind = $6
               WHERE u.disabled_at IS NULL AND a.principal_id IS NULL
               ON CONFLICT (lower(email)) DO UPDATE SET
                 invite_id = excluded.invite_id, email = excluded.email, invited_by = excluded.invited_by,
                 existing_user = excluded.existing_user, code_sha256 = excluded.code_sha256,
                 expires_at = excluded.expires_at
               RETURNING invite_id, email, invited_by, existing_user, expires_at"#,
            draft.id.as_str(), draft.email, draft.invited_by.as_str(), &draft.code_sha256[..],
            draft.valid_for.as_secs_f64(), PrincipalKind::User.as_str()
        ).fetch_optional(conn).await?;
        row.map(PendingAdminInvite::try_from).transpose()
    }

    /// Revoke the current code for the address. Lock authorization through
    /// the audit commit, just as on issuance.
    pub async fn cancel_admin_invite(
        conn: &mut PgConnection,
        scope: &TenantScope,
        email: &str,
        by: &UserId,
    ) -> Result<Option<InviteId>, StoreError> {
        if !scope.is_instance() || !active_admin(conn, by).await? {
            return Ok(None);
        }
        sqlx::query_scalar!(
            r#"DELETE FROM public.instance_admin_invitations
               WHERE lower(email) = lower($1::text COLLATE "C") RETURNING invite_id"#,
            email
        )
        .fetch_optional(conn)
        .await?
        .map(|id| decode("instance_admin_invitations.invite_id", id))
        .transpose()
    }

    /// A preview for the holder, without reserving or spending the capability.
    pub async fn pending_admin_invite(
        conn: &mut PgConnection,
        digest: &[u8; 32],
    ) -> Result<Option<PendingAdminInvite>, StoreError> {
        sqlx::query_as!(
            Row,
            "SELECT invite_id, email, invited_by, existing_user, expires_at
             FROM public.instance_admin_invitations
             WHERE code_sha256 = $1 AND expires_at > clock_timestamp()",
            &digest[..]
        )
        .fetch_optional(conn)
        .await?
        .map(PendingAdminInvite::try_from)
        .transpose()
    }

    /// A savepoint rolls back registration on refusal even when the caller
    /// commits its refused audit row. A successful grant requires outer commit.
    pub async fn accept_admin_invite(
        conn: &mut PgConnection,
        digest: &[u8; 32],
        account: AdminInviteAccount<'_>,
    ) -> Result<Option<PendingAdminInvite>, StoreError> {
        let mut tx = conn.begin().await?;
        let outcome = spend(&mut tx, digest, account).await?;
        if outcome.is_some() {
            tx.commit().await?;
        } else {
            tx.rollback().await?;
        }
        Ok(outcome)
    }
}

async fn spend(
    conn: &mut PgConnection,
    digest: &[u8; 32],
    account: AdminInviteAccount<'_>,
) -> Result<Option<PendingAdminInvite>, StoreError> {
    let Some(invite) = ManageCatalog::pending_admin_invite(conn, digest).await? else {
        return Ok(None);
    };
    if !active_admin(conn, &invite.invited_by).await? {
        return Ok(None);
    }
    let Some((user, keep)) = recipient(conn, &invite, account).await? else {
        return Ok(None);
    };
    let active = sqlx::query_scalar!(
        r#"SELECT user_id FROM public.users WHERE user_id = $1
           AND lower(email) = lower($2::text COLLATE "C") AND disabled_at IS NULL FOR UPDATE"#,
        user.as_str(),
        invite.email
    )
    .fetch_optional(&mut *conn)
    .await?;
    if active.is_none() {
        return Ok(None);
    }
    let spent = sqlx::query_scalar!(
        "DELETE FROM public.instance_admin_invitations WHERE invite_id = $1
         AND code_sha256 = $2 AND expires_at > clock_timestamp()
         AND NOT EXISTS (SELECT 1 FROM public.instance_admins
                         WHERE principal_kind = $3 AND principal_id = $4)
         RETURNING invite_id",
        invite.id.as_str(),
        &digest[..],
        PrincipalKind::User.as_str(),
        user.as_str()
    )
    .fetch_optional(&mut *conn)
    .await?;
    if spent.is_none() {
        return Ok(None);
    }
    crate::access::sessions::revoke_others(&mut *conn, user, keep).await?;
    insert_grant(
        conn,
        PrincipalKind::User,
        user.as_str(),
        invite.invited_by.as_str(),
    )
    .await?;
    Ok(Some(invite))
}

async fn recipient<'a>(
    conn: &mut PgConnection,
    invite: &PendingAdminInvite,
    account: AdminInviteAccount<'a>,
) -> Result<Option<(&'a UserId, Option<uuid::Uuid>)>, StoreError> {
    let user = match (&invite.existing_user, account) {
        (Some(expected), AdminInviteAccount::Existing(id, session)) if id == expected => {
            (id, session)
        }
        (None, AdminInviteAccount::New(user))
            if user.email.eq_ignore_ascii_case(&invite.email) && user.password_hash.is_some() =>
        {
            let mut savepoint = conn.begin().await?;
            let inserted = insert_user(&mut *savepoint, user).await;
            match settle(savepoint, inserted).await? {
                Ok(_) => (user.id, None),
                Err(Refusal::Taken(_)) => return Ok(None),
                Err(Refusal::ParentGone) => {
                    return Err(StoreError::Invariant("users has no parent"));
                }
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(user))
}
