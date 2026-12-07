//! User accounts (`public.users`, migration `0013_access.sql`; M5 Task A1).
//! Human review: auth.
//! - `identity`: operator-provisioned issuer and subject links.
//! - `directory`: instance-only account search.
//! - `admin_invites`: single-use instance administrator invitations.

mod admin_invites;
mod directory;
mod identity;

pub use admin_invites::{AdminInviteAccount, AdminInviteDraft, PendingAdminInvite};
pub use directory::DirectoryUser;
pub use identity::{ExternalIdentity, IdentityError};

use std::fmt;

use crate::pool::{MapQueryExt as _, TrackedPool};
use liberty_core::{EmailAddress, ProjectId, Timestamp, UserId, redacted_option};
use time::OffsetDateTime;

use super::error::{AccessError, timestamp};
use crate::catalog::decode;
use crate::error::StoreError;
use crate::sqlstate::{constraint_name, is_unique_violation};

/// User account operations on [`AccessCatalog::users`](super::AccessCatalog::users).
#[derive(Debug, Clone, Copy)]
pub struct Users<'c> {
    pool: &'c TrackedPool,
}

/// A stored user row from `public.users`.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredUser {
    /// Stable user identifier (`users.user_id`).
    pub id: UserId,
    /// User e-mail address (case-insensitively unique via `users_email_lower`).
    pub email: String,
    /// Display name.
    pub name: String,
    /// Argon2id PHC password hash, or `None` for passwordless accounts.
    pub password_hash: Option<String>,
    /// When the account was created.
    pub created_at: Timestamp,
    /// When the account was disabled, if disabled.
    pub disabled_at: Option<Timestamp>,
}

/// Formats the shared `Debug` fields of [`StoredUser`] and [`NewUser`] with
/// the password hash redacted; callers append any extra fields and finish it.
fn debug_user_fields<'f, 'b>(
    f: &'f mut fmt::Formatter<'b>,
    struct_name: &str,
    (id, email, name): (&UserId, &str, &str),
    password_hash: Option<&'static str>,
) -> fmt::DebugStruct<'f, 'b> {
    let mut shown = f.debug_struct(struct_name);
    shown
        .field("id", id)
        .field("email", &email)
        .field("name", &name)
        .field("password_hash", &password_hash);
    shown
}

/// Never prints the password hash.
impl fmt::Debug for StoredUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug_user_fields(
            f,
            "StoredUser",
            (&self.id, &self.email, &self.name),
            redacted_option(self.password_hash.as_ref()),
        )
        .field("created_at", &self.created_at)
        .field("disabled_at", &self.disabled_at)
        .finish()
    }
}

/// Input to create a user in `public.users`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NewUser<'a> {
    /// Stable user identifier.
    pub id: &'a UserId,
    /// E-mail address, checked by [`EmailAddress::check`] before any SQL.
    pub email: &'a str,
    /// Display name.
    pub name: &'a str,
    /// Argon2id PHC password hash, or `None`.
    pub password_hash: Option<&'a str>,
}

/// Never prints the password hash.
impl fmt::Debug for NewUser<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug_user_fields(
            f,
            "NewUser",
            (self.id, self.email, self.name),
            redacted_option(self.password_hash.as_ref()),
        )
        .finish()
    }
}

struct UserRow {
    user_id: String,
    email: String,
    name: String,
    password_hash: Option<String>,
    created_at: OffsetDateTime,
    disabled_at: Option<OffsetDateTime>,
}

impl TryFrom<UserRow> for StoredUser {
    type Error = StoreError;

    fn try_from(row: UserRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: decode("users.user_id", row.user_id)?,
            email: row.email,
            name: row.name,
            password_hash: row.password_hash,
            created_at: timestamp("users.created_at", row.created_at)?,
            disabled_at: row
                .disabled_at
                .map(|at| timestamp("users.disabled_at", at))
                .transpose()?,
        })
    }
}

impl<'c> Users<'c> {
    pub(crate) fn new(pool: &'c TrackedPool) -> Self {
        Self { pool }
    }

    /// Inserts a new user account. Rejects invalid or over-long e-mails before
    /// SQL, and maps unique violations on `users_email_lower` and `users_pkey`
    /// to typed [`AccessError`] variants.
    pub async fn create(&self, user: NewUser<'_>) -> Result<StoredUser, AccessError> {
        EmailAddress::check(user.email)?;
        let row = insert_user(self.pool, user)
            .await
            .map_err(|error| map_create_error(error, user.id))?;
        Ok(StoredUser::try_from(row)?)
    }

    /// Looks up a user by id (`users_pkey`).
    pub async fn find_by_id(&self, id: &UserId) -> Result<Option<StoredUser>, StoreError> {
        sqlx::query_as!(
            UserRow,
            "SELECT user_id, email, name, password_hash, created_at, disabled_at
             FROM public.users
             WHERE user_id = $1",
            id.as_str(),
        )
        .fetch_decoded_optional(self.pool)
        .await
    }

    /// Looks up a user by e-mail address case-insensitively via the
    /// `users_email_lower` expression index (`lower(email) COLLATE "C"`).
    /// Validates `email` before SQL so hostile inputs return
    /// [`AccessError::InvalidEmail`].
    pub async fn find_by_email(&self, email: &str) -> Result<Option<StoredUser>, AccessError> {
        EmailAddress::check(email)?;
        Ok(sqlx::query_as!(
            UserRow,
            r#"SELECT user_id, email, name, password_hash, created_at, disabled_at
               FROM public.users
               WHERE lower(email) COLLATE "C" = lower($1::text COLLATE "C")"#,
            email,
        )
        .fetch_decoded_optional(self.pool)
        .await?)
    }

    /// Looks up project members in `project` whose ids appear in `ids` in a
    /// single query (zero N+1; enforces project isolation).
    pub async fn find_project_members_by_ids(
        &self,
        project: &ProjectId,
        ids: &[String],
    ) -> Result<Vec<StoredUser>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_as!(
            UserRow,
            "SELECT u.user_id, u.email, u.name, u.password_hash, u.created_at, u.disabled_at
             FROM public.users u
             INNER JOIN public.memberships m ON m.user_id = u.user_id
             WHERE m.project_id = $1 AND u.user_id = ANY($2::text[])",
            project.as_str(),
            ids,
        )
        .fetch_decoded_all(self.pool)
        .await
    }

    /// Looks up users who share at least one project membership with `caller`
    /// and whose ids appear in `ids` (for global-host lookups without leaking
    /// unrelated tenants).
    pub async fn find_co_members_by_ids(
        &self,
        caller: &UserId,
        ids: &[String],
    ) -> Result<Vec<StoredUser>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_as!(
            UserRow,
            "SELECT DISTINCT u.user_id, u.email, u.name, u.password_hash, u.created_at, u.disabled_at
             FROM public.users u
             INNER JOIN public.memberships them ON them.user_id = u.user_id
             INNER JOIN public.memberships me
               ON me.project_id = them.project_id AND me.user_id = $1
             WHERE u.user_id = ANY($2::text[])",
            caller.as_str(),
            ids,
        )
        .fetch_decoded_all(self.pool)
        .await
    }

    /// Replaces the stored password hash of `id` (e.g., on transparent rehash
    /// after an Argon2id parameter upgrade).
    pub async fn update_password_hash(
        &self,
        id: &UserId,
        password_hash: &str,
    ) -> Result<(), AccessError> {
        let updated = sqlx::query_scalar!(
            "UPDATE public.users
             SET password_hash = $2
             WHERE user_id = $1
             RETURNING user_id",
            id.as_str(),
            password_hash,
        )
        .fetch_optional(self.pool)
        .await?;
        if updated.is_none() {
            return Err(AccessError::UserNotFound(id.clone()));
        }
        Ok(())
    }

    /// Marks `id` as disabled (idempotent: preserves the original `disabled_at`
    /// timestamp if already disabled).
    pub async fn disable(&self, id: &UserId) -> Result<(), AccessError> {
        let updated = sqlx::query_scalar!(
            "UPDATE public.users
             SET disabled_at = COALESCE(disabled_at, now())
             WHERE user_id = $1
             RETURNING user_id",
            id.as_str(),
        )
        .fetch_optional(self.pool)
        .await?;
        if updated.is_none() {
            return Err(AccessError::UserNotFound(id.clone()));
        }
        Ok(())
    }
}

async fn insert_user<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    user: NewUser<'_>,
) -> Result<UserRow, sqlx::Error> {
    sqlx::query_as!(
        UserRow,
        "INSERT INTO public.users (user_id, email, name, password_hash)
             VALUES ($1, $2, $3, $4)
             RETURNING user_id, email, name, password_hash, created_at, disabled_at",
        user.id.as_str(),
        user.email,
        user.name,
        user.password_hash,
    )
    .fetch_one(executor)
    .await
}

fn map_create_error(error: sqlx::Error, id: &UserId) -> AccessError {
    if is_unique_violation(&error) {
        match constraint_name(&error) {
            Some("users_email_lower") => return AccessError::EmailExists,
            Some("users_pkey") => return AccessError::UserExists(id.clone()),
            _ => {}
        }
    }
    AccessError::from(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_password_hash() {
        let id: UserId = "user-1".parse().unwrap();
        let secret = "$argon2id$v=19$m=19456,t=2,p=1$secret-salt$secret-hash";
        let new_user = NewUser {
            id: &id,
            email: "a@example.test",
            name: "Alice",
            password_hash: Some(secret),
        };
        assert!(!format!("{new_user:?}").contains("secret"));

        let stored = StoredUser {
            id,
            email: "a@example.test".to_owned(),
            name: "Alice".to_owned(),
            password_hash: Some(secret.to_owned()),
            created_at: Timestamp::from_micros(0).unwrap(),
            disabled_at: None,
        };
        assert!(!format!("{stored:?}").contains("secret"));
    }
}
