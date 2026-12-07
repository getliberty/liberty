//! Access requests (`public.access_requests`, migration
//! `0113_access_requests.sql`): a user asks to join a project (type
//! `access`) or, as a member, for another role (type `role`). The
//! requester's statements here are unscoped by tenancy: the signed-in user
//! is the authority over their own requests, and a requester is outside the
//! project by definition. The approver's statements (`review`) are scoped
//! like every management statement. Request age reads the database clock,
//! so one clock decides. At most one pending request per user, project and
//! type (`access_requests_pending`); a pending request older than the
//! lifetime is renewed in place by a new one.
//! Human review: auth, tenancy, transactions.

mod record;
mod review;

use std::time::Duration;

use liberty_core::{AccessRequestId, ProjectId, UserId};
use sqlx::{Connection, PgConnection};

use crate::error::StoreError;
use crate::manage::{ManageCatalog, Refusal, settle};

pub(crate) use record::AccessRequestRow;
pub use record::{AccessRequestKind, AccessRequestStatus, StoredAccessRequest};
pub use review::AccessRequestLock;

/// A request to store. Its fields are validated by the caller; the table's
/// checks hold them too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessRequestDraft<'a> {
    /// A fresh id.
    pub id: &'a AccessRequestId,
    /// The project asked for.
    pub project: &'a ProjectId,
    /// The requester; also its `updated_by`.
    pub user: &'a UserId,
    /// What it asks for.
    pub kind: AccessRequestKind,
    /// The role asked for.
    pub requested_role: Option<&'a str>,
    /// The requester's note.
    pub note: Option<&'a str>,
    /// The page the request was made from.
    pub request_url: Option<&'a str>,
    /// How long a pending request stays live: an older one is renewed.
    pub lifetime: Duration,
}

/// Where a user stands on asking one project for one kind of request,
/// within the lifetime; read with [`ManageCatalog::access_request_standing`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessRequestStanding {
    /// Whether the user is a direct member of the project.
    pub member: bool,
    /// Whether a live pending request of this kind exists.
    pub pending: bool,
    /// Whether a request of this kind made within the lifetime was
    /// declined.
    pub declined: bool,
    /// The user's live pending requests across every project.
    pub pending_total: i64,
}

/// What storing a request did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessRequestCreation {
    /// Stored, pending (a stale pending one of the same kind is replaced).
    Created(Box<StoredAccessRequest>),
    /// A live pending request of the same kind exists: nothing changed.
    PendingExists,
    /// The project has no such role, or the project is gone.
    RoleOrProjectGone,
}

/// A duration as `make_interval(secs => …)` takes it.
pub(crate) fn seconds(lifetime: Duration) -> f64 {
    lifetime.as_secs_f64()
}

impl ManageCatalog {
    /// Locks active `user`'s row against another of its access request
    /// creations (`FOR NO KEY UPDATE`: foreign-key checks still pass) until
    /// the transaction ends, so a count of its pending requests stays true
    /// until it inserts. `false` when the user is gone or disabled.
    pub async fn lock_requester(
        conn: &mut PgConnection,
        user: &UserId,
    ) -> Result<bool, StoreError> {
        let locked = sqlx::query_scalar!(
            "SELECT u.user_id FROM public.users u
             WHERE u.user_id = $1 AND u.disabled_at IS NULL
             FOR NO KEY UPDATE",
            user.as_str(),
        )
        .fetch_optional(conn)
        .await?;
        Ok(locked.is_some())
    }

    /// Where `user` stands on asking `project` for `kind`, counting requests
    /// made within `lifetime`. `None` when the project does not exist. O(1)
    /// index probes, plus the user's pending requests
    /// (`access_requests_requester`).
    pub async fn access_request_standing(
        conn: &mut PgConnection,
        user: &UserId,
        project: &ProjectId,
        kind: AccessRequestKind,
        lifetime: Duration,
    ) -> Result<Option<AccessRequestStanding>, StoreError> {
        let row = sqlx::query_file!(
            "src/manage/projects/access_requests/standing.sql",
            project.as_str(),
            user.as_str(),
            kind.as_str(),
            seconds(lifetime),
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|row| AccessRequestStanding {
            member: row.member,
            pending: row.pending,
            declined: row.declined,
            pending_total: row.pending_total,
        }))
    }

    /// Stores `draft` as pending, replacing a stale pending request of the
    /// same user, project and kind (one older than `draft.lifetime`). A
    /// refusal rolls back only this statement (a savepoint).
    pub async fn create_access_request(
        conn: &mut PgConnection,
        draft: AccessRequestDraft<'_>,
    ) -> Result<AccessRequestCreation, StoreError> {
        let mut savepoint = conn.begin().await?;
        let created = sqlx::query_file_as!(
            AccessRequestRow,
            "src/manage/projects/access_requests/create.sql",
            draft.id.as_str(),
            draft.project.as_str(),
            draft.user.as_str(),
            draft.kind.as_str(),
            draft.requested_role,
            draft.note,
            draft.request_url,
            seconds(draft.lifetime),
        )
        .fetch_optional(&mut *savepoint)
        .await;
        match settle(savepoint, created).await? {
            Ok(Some(row)) => Ok(AccessRequestCreation::Created(Box::new(row.try_into()?))),
            // The conflicting pending request is still live.
            Ok(None) => Ok(AccessRequestCreation::PendingExists),
            Err(Refusal::ParentGone) => Ok(AccessRequestCreation::RoleOrProjectGone),
            // A random 128-bit id met an existing one.
            Err(Refusal::Taken(error)) => Err(error.into()),
        }
    }

    /// `user`'s own access requests, newest first, at most `limit`:
    /// O(log n + k) over `access_requests_requester`.
    pub async fn own_access_requests(
        conn: &mut PgConnection,
        user: &UserId,
        limit: std::num::NonZeroU8,
    ) -> Result<Vec<StoredAccessRequest>, StoreError> {
        let rows = sqlx::query_as!(
            AccessRequestRow,
            r#"SELECT r.request_id, r.project_id, r.requested_by, r.type AS kind,
                      r.requested_role, r.note, r.request_url, r.status,
                      r.created_at, r.updated_at, r.updated_by
               FROM public.access_requests r
               WHERE r.requested_by = $1
               ORDER BY r.created_at DESC, r.request_id LIMIT $2"#,
            user.as_str(),
            i64::from(limit.get()),
        )
        .fetch_all(conn)
        .await?;
        rows.into_iter().map(TryInto::try_into).collect()
    }
}
