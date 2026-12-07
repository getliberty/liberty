//! SQL operations for organization collaboration stores and comment lookups.
//! Human review: tenancy and lifecycle (`tombstone`, `purge_rows`, `delete_store`).

use liberty_core::OrganizationId;
use liberty_mutate::COMMENT_TYPE;
use sqlx::PgExecutor;

use super::handle::CollaborationStoreHandle;
use crate::documents::DocumentBody;
use crate::error::StoreError;
use crate::pool::TrackedPool;
use crate::sqlstate;

/// A stored comment row read from a collaboration store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCommentRow {
    /// Document `_id`.
    pub id: String,
    /// Document `_rev`.
    pub rev: String,
    /// Raw stored JSON body text.
    pub body: DocumentBody,
}

/// Organization collaboration store operations (`Store::collaboration`).
#[derive(Debug, Clone, Copy)]
pub struct CollaborationStores<'s> {
    pool: &'s TrackedPool,
}

impl<'s> CollaborationStores<'s> {
    pub(crate) fn new(pool: &'s TrackedPool) -> Self {
        Self { pool }
    }

    /// Lazily ensures a live collaboration store row exists for `organization`
    /// and returns its handle. Returns [`StoreError::OrganizationNotFound`]
    /// when `organization` does not exist or its store is tombstoned.
    pub async fn ensure(
        &self,
        organization: &OrganizationId,
    ) -> Result<CollaborationStoreHandle, StoreError> {
        let inserted = sqlx::query!(
            "INSERT INTO public.collaboration_stores (organization_id)
             VALUES ($1)
             ON CONFLICT (organization_id) DO NOTHING",
            organization.as_str(),
        )
        .execute(self.pool)
        .await;
        if let Err(err) = inserted {
            if sqlstate::is_foreign_key_violation(&err) {
                return Err(StoreError::OrganizationNotFound);
            }
            return Err(err.into());
        }
        self.find(organization)
            .await?
            .ok_or(StoreError::OrganizationNotFound)
    }

    /// Looks up the live collaboration store for `organization`, if any.
    pub async fn find(
        &self,
        organization: &OrganizationId,
    ) -> Result<Option<CollaborationStoreHandle>, StoreError> {
        let id = sqlx::query_scalar!(
            "SELECT dataset_id FROM public.collaboration_stores
             WHERE organization_id = $1 AND deleted_at IS NULL",
            organization.as_str(),
        )
        .fetch_optional(self.pool)
        .await?;
        id.map(|id| CollaborationStoreHandle::from_stored(organization.clone(), id))
            .transpose()
    }

    /// Reads one stored comment document by `_id` from `handle`.
    pub async fn get_comment(
        &self,
        handle: &CollaborationStoreHandle,
        id: &str,
    ) -> Result<Option<StoredCommentRow>, StoreError> {
        let found = get_comment_on(self.pool, handle.id(), id, ParentProjection::Omit).await?;
        Ok(found.map(|(row, _)| row))
    }

    /// Lists up to `max_replies` direct replies whose
    /// `parentCommentId == parent_id` in `handle`, ordered by `_id`. Backed by
    /// the partial index `documents_collab_parent`. Returns
    /// [`StoreError::TooManyCommentReplies`] if more than `max_replies` exist.
    pub async fn list_replies(
        &self,
        handle: &CollaborationStoreHandle,
        parent_id: &str,
        max_replies: usize,
    ) -> Result<Vec<StoredCommentRow>, StoreError> {
        list_replies_on(self.pool, handle.id(), parent_id, max_replies).await
    }

    /// Tombstones `handle` so no new commits can land and rows may be purged.
    pub async fn tombstone(&self, handle: &CollaborationStoreHandle) -> Result<(), StoreError> {
        sqlx::query!(
            "UPDATE public.collaboration_stores
             SET deleted_at = now()
             WHERE dataset_id = $1 AND deleted_at IS NULL",
            handle.id(),
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// Deletes up to `batch_limit` rows per write-path table for a tombstoned
    /// collaboration store (`liberty_write.purge_dataset_rows`).
    pub async fn purge_rows(
        &self,
        handle: &CollaborationStoreHandle,
        batch_limit: i32,
    ) -> Result<i64, StoreError> {
        let deleted = sqlx::query_scalar!(
            r#"SELECT liberty_write.purge_dataset_rows($1, $2) AS "deleted!""#,
            handle.id(),
            batch_limit,
        )
        .fetch_one(self.pool)
        .await?;
        Ok(deleted)
    }

    /// Deletes the `public.collaboration_stores` row for `handle`. Refused by
    /// the `collaboration_store_has_no_rows` trigger (`23503`) while any rows
    /// remain.
    pub async fn delete_store(&self, handle: &CollaborationStoreHandle) -> Result<(), StoreError> {
        sqlx::query!(
            "DELETE FROM public.collaboration_stores WHERE dataset_id = $1",
            handle.id(),
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }
}

/// Reads one comment and its optional `parentCommentId` inside an executor or
/// locked transaction.
pub(super) async fn get_comment_with_parent_on<'e>(
    executor: impl PgExecutor<'e>,
    ds_id: i32,
    id: &str,
) -> Result<Option<(StoredCommentRow, Option<String>)>, StoreError> {
    get_comment_on(executor, ds_id, id, ParentProjection::Include).await
}

enum ParentProjection {
    Omit,
    Include,
}

/// A point lookup by dataset and id. Only the thread lock needs the parent.
/// Avoid parsing the body as JSONB for ordinary reads, even on generic plans.
async fn get_comment_on<'e>(
    executor: impl PgExecutor<'e>,
    ds_id: i32,
    id: &str,
    parent: ParentProjection,
) -> Result<Option<(StoredCommentRow, Option<String>)>, StoreError> {
    let row = sqlx::query!(
        r#"SELECT id, rev, body,
                  CASE WHEN $4 THEN body::jsonb ->> 'parentCommentId' END AS parent_id
           FROM public.documents
           WHERE dataset_id = $1 AND dataset_id < 0 AND id = $2 AND type = $3"#,
        ds_id,
        id,
        COMMENT_TYPE,
        matches!(parent, ParentProjection::Include),
    )
    .fetch_optional(executor)
    .await?;
    row.map(|r| Ok((decode_comment_row(r.id, r.rev, r.body)?, r.parent_id)))
        .transpose()
}

/// Lists up to `max_replies` direct replies inside an executor or locked
/// transaction, using the partial index `documents_collab_parent` (`dataset_id < 0`,
/// `COLLATE "C"`, explicit `IS NOT NULL` predicate for generic plans).
pub(super) async fn list_replies_on<'e>(
    executor: impl PgExecutor<'e>,
    ds_id: i32,
    parent_id: &str,
    max_replies: usize,
) -> Result<Vec<StoredCommentRow>, StoreError> {
    let Ok(fetch_limit) = i64::try_from(max_replies.saturating_add(1)) else {
        return Err(StoreError::Invariant("max_replies exceeds i64::MAX"));
    };
    let rows = sqlx::query_file!(
        "src/collaboration/list_replies.sql",
        ds_id,
        parent_id,
        fetch_limit,
    )
    .fetch_all(executor)
    .await?;
    if rows.len() > max_replies {
        return Err(StoreError::TooManyCommentReplies {
            parent_id: parent_id.to_owned(),
            limit: max_replies,
        });
    }
    rows.into_iter()
        .map(|r| decode_comment_row(r.id, r.rev, r.body))
        .collect()
}

/// Verifies that `handle` is still live inside an open query snapshot.
pub(crate) async fn verify_live_on<'e>(
    executor: impl PgExecutor<'e>,
    handle: &CollaborationStoreHandle,
) -> Result<(), StoreError> {
    let live = sqlx::query_scalar!(
        "SELECT dataset_id FROM public.collaboration_stores
         WHERE dataset_id = $1 AND deleted_at IS NULL",
        handle.id(),
    )
    .fetch_optional(executor)
    .await?;
    if live.is_none() {
        return Err(StoreError::OrganizationNotFound);
    }
    Ok(())
}

fn decode_comment_row(
    id: String,
    rev: String,
    body: String,
) -> Result<StoredCommentRow, StoreError> {
    let body = DocumentBody::from_json(body).map_err(|err| StoreError::InvalidDocument {
        id: id.clone(),
        reason: err.to_string(),
    })?;
    Ok(StoredCommentRow { id, rev, body })
}
