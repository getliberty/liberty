//! Organization creation, renaming/slug updates and deletion (`org.create`,
//! `org.update`, `org.delete`).
//!
//! **Lock order:** the management pipeline takes `FOR NO KEY UPDATE` on the
//! organization row before resolving scope (`tenant_lock.rs`). Deletion
//! upgrades that same row lock to `FOR UPDATE` (`lock_organization_for_delete`),
//! checks for child projects or non-empty collaboration stores, and deletes
//! the row inside a savepoint so a racing insert outside the pipeline still
//! leaves the transaction usable. Human review: tenancy, locks, data deletion.

use liberty_core::OrganizationId;
use sqlx::{Connection, PgConnection};

use super::members::target;
use super::{OrganizationRow, StoredOrganization};
use crate::error::StoreError;
use crate::manage::projects::FirstMember;
use crate::manage::savepoint::{Attempt, Refusal, random_id, settle, settle_delete, with_fresh_id};
use crate::manage::scope::{ManageCatalog, TenantScope};
use crate::sqlstate::constraint_name;

/// The unique constraint on `organizations.slug`.
const SLUG_CONSTRAINT: &str = "organizations_slug_key";

/// An organization to create ([`ManageCatalog::create_organization`]).
#[derive(Debug, Clone, Copy)]
pub struct OrganizationDraft<'a> {
    /// Its display name.
    pub name: &'a str,
    /// Its optional URL slug (already validated).
    pub slug: Option<&'a str>,
    /// Who joins it as its first administrator, if anyone.
    pub first_member: Option<FirstMember<'a>>,
}

/// What [`ManageCatalog::update_organization`] changes: `None` keeps a field;
/// `slug: Some(None)` clears the slug.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OrganizationChange<'a> {
    /// The new display name.
    pub name: Option<&'a str>,
    /// The new URL slug (`Some(None)` clears it).
    pub slug: Option<Option<&'a str>>,
}

/// Why an organization cannot be deleted right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrganizationDeleteBlocker {
    /// The organization still owns one or more projects.
    HasProjects,
    /// The organization has a collaboration store with unpurged rows.
    HasCollaborationData,
}

impl ManageCatalog {
    /// Creates `draft` under a fresh random id (`o` + 8 of `a-z0-9`, retried on
    /// primary-key collision; a taken slug fails immediately with
    /// [`StoreError::OrganizationSlugExists`]), then adds its first member on
    /// `conn` in the same transaction. Requires an instance scope.
    pub async fn create_organization(
        conn: &mut PgConnection,
        scope: &TenantScope,
        draft: &OrganizationDraft<'_>,
    ) -> Result<OrganizationRow, StoreError> {
        if !scope.is_instance() {
            return Err(StoreError::OrganizationNotFound);
        }
        let mut request = CreateOrganization {
            conn,
            name: draft.name,
            slug: draft.slug,
        };
        let outcome = with_fresh_id(
            &mut request,
            || format!("o{}", random_id()),
            |request, id| Box::pin(request.insert(id)),
        )
        .await?;
        let row = match outcome {
            Ok(row) => row,
            Err(Refusal::Taken(error)) => return Err(error.into()),
            Err(Refusal::ParentGone) => return Err(StoreError::OrganizationNotFound),
        };
        if let Some(member) = draft.first_member {
            request.add_member(&row.organization_id, member).await?;
        }
        row.try_into()
    }

    /// Updates an organization's display name and/or slug;
    /// [`StoreError::OrganizationSlugExists`] when the slug is taken,
    /// [`StoreError::OrganizationNotFound`] when missing, outside the scope, or
    /// seen only through a project.
    pub async fn update_organization(
        conn: &mut PgConnection,
        scope: &TenantScope,
        id: &OrganizationId,
        change: OrganizationChange<'_>,
    ) -> Result<OrganizationRow, StoreError> {
        let ids = target(scope, id)?;
        let (set_slug, slug) = match change.slug {
            Some(slug) => (true, slug),
            None => (false, None),
        };
        let mut savepoint = conn.begin().await?;
        let updated = sqlx::query_as!(
            StoredOrganization,
            "UPDATE public.organizations o
             SET name = COALESCE($3, o.name),
                 slug = CASE WHEN $4 THEN $5 ELSE o.slug END,
                 updated_at = now()
             WHERE o.organization_id = ANY($1) AND o.organization_id = $2
             RETURNING o.organization_id, o.name, o.slug, o.created_at, o.updated_at",
            &ids as &[&str],
            id.as_str(),
            change.name,
            set_slug,
            slug,
        )
        .fetch_optional(&mut *savepoint)
        .await;
        match settle(savepoint, updated).await? {
            Ok(Some(row)) => row.try_into(),
            Ok(None) | Err(Refusal::ParentGone) => Err(StoreError::OrganizationNotFound),
            Err(Refusal::Taken(error)) if constraint_name(&error) == Some(SLUG_CONSTRAINT) => {
                Err(StoreError::OrganizationSlugExists)
            }
            Err(Refusal::Taken(error)) => Err(error.into()),
        }
    }

    /// Locks `id` (`FOR UPDATE`) in `scope` and returns its creation instant in
    /// Unix microseconds: the identity a deletion is confirmed against. `None`
    /// when missing or gone; [`StoreError::OrganizationNotFound`] when outside
    /// the scope or seen only through a project.
    pub async fn lock_organization_for_delete(
        conn: &mut PgConnection,
        scope: &TenantScope,
        id: &OrganizationId,
    ) -> Result<Option<i64>, StoreError> {
        let ids = target(scope, id)?;
        Ok(sqlx::query_scalar!(
            r#"SELECT (EXTRACT(EPOCH FROM o.created_at) * 1000000)::bigint AS "micros!"
               FROM public.organizations o
               WHERE o.organization_id = ANY($1) AND o.organization_id = $2
               FOR UPDATE OF o"#,
            &ids as &[&str],
            id.as_str(),
        )
        .fetch_optional(conn)
        .await?)
    }

    /// Checks whether `id` has child projects or non-empty collaboration data
    /// that block deletion. Call after [`Self::lock_organization_for_delete`].
    pub async fn organization_delete_blocker(
        conn: &mut PgConnection,
        scope: &TenantScope,
        id: &OrganizationId,
    ) -> Result<Option<OrganizationDeleteBlocker>, StoreError> {
        let ids = target(scope, id)?;
        let row = sqlx::query!(
            r#"SELECT
                 EXISTS(SELECT 1 FROM public.projects p WHERE p.organization_id = o.organization_id)
                   AS "has_projects!",
                 EXISTS(
                   SELECT 1 FROM public.collaboration_stores c
                   WHERE c.organization_id = o.organization_id
                     AND (
                       EXISTS(SELECT 1 FROM public.documents d WHERE d.dataset_id = c.dataset_id)
                       OR EXISTS(SELECT 1 FROM public.txn_index t WHERE t.dataset_id = c.dataset_id)
                       OR EXISTS(SELECT 1 FROM public.txn_pending t WHERE t.dataset_id = c.dataset_id)
                       OR EXISTS(SELECT 1 FROM public.txn_seq t WHERE t.dataset_id = c.dataset_id)
                       OR EXISTS(SELECT 1 FROM public.txn_docs t WHERE t.dataset_id = c.dataset_id)
                       OR EXISTS(SELECT 1 FROM public.txn_log t WHERE t.dataset_id = c.dataset_id)
                       OR EXISTS(SELECT 1 FROM public.history_snapshots h WHERE h.dataset_id = c.dataset_id)
                     )
                 ) AS "has_collab!"
               FROM public.organizations o
               WHERE o.organization_id = ANY($1) AND o.organization_id = $2"#,
            &ids as &[&str],
            id.as_str(),
        )
        .fetch_optional(conn)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        if row.has_projects {
            Ok(Some(OrganizationDeleteBlocker::HasProjects))
        } else if row.has_collab {
            Ok(Some(OrganizationDeleteBlocker::HasCollaborationData))
        } else {
            Ok(None)
        }
    }

    /// Deletes `id` in `scope`; `false` when already absent. Memberships and
    /// empty collaboration stores cascade; `organizations_cleanup_robots`
    /// removes organization-managed robots and memberships. A foreign-key
    /// refusal rolls back only its savepoint and returns
    /// [`StoreError::OrganizationNotEmpty`].
    pub async fn delete_organization(
        conn: &mut PgConnection,
        scope: &TenantScope,
        id: &OrganizationId,
    ) -> Result<bool, StoreError> {
        let ids = target(scope, id)?;
        let mut savepoint = conn.begin().await?;
        let deleted = sqlx::query_scalar!(
            "DELETE FROM public.organizations o
             WHERE o.organization_id = ANY($1) AND o.organization_id = $2
             RETURNING o.organization_id",
            &ids as &[&str],
            id.as_str(),
        )
        .fetch_optional(&mut *savepoint)
        .await;
        settle_delete(savepoint, deleted, StoreError::OrganizationNotEmpty).await
    }
}

struct CreateOrganization<'a> {
    conn: &'a mut PgConnection,
    name: &'a str,
    slug: Option<&'a str>,
}

impl CreateOrganization<'_> {
    /// Inserts under `id` in a savepoint; a slug collision returns
    /// `Err(StoreError::OrganizationSlugExists)` immediately instead of
    /// retrying under another id.
    async fn insert(&mut self, id: String) -> Attempt<StoredOrganization> {
        let mut savepoint = self.conn.begin().await?;
        let inserted = sqlx::query_as!(
            StoredOrganization,
            "INSERT INTO public.organizations (organization_id, name, slug)
             VALUES ($1, $2, $3)
             RETURNING organization_id, name, slug, created_at, updated_at",
            &id,
            self.name,
            self.slug,
        )
        .fetch_one(&mut *savepoint)
        .await;
        match settle(savepoint, inserted).await? {
            Err(Refusal::Taken(error)) if constraint_name(&error) == Some(SLUG_CONSTRAINT) => {
                Err(StoreError::OrganizationSlugExists)
            }
            outcome => Ok(outcome),
        }
    }

    async fn add_member(
        &mut self,
        organization: &str,
        member: FirstMember<'_>,
    ) -> Result<(), StoreError> {
        let ids = [organization];
        sqlx::query_scalar!(
            "INSERT INTO public.organization_memberships (organization_id, user_id, role_name)
             SELECT o.organization_id, $3, $4 FROM public.organizations o
             WHERE o.organization_id = ANY($1) AND o.organization_id = $2
             RETURNING user_id",
            &ids as &[&str],
            organization,
            member.user.as_str(),
            member.role_name,
        )
        .fetch_optional(&mut *self.conn)
        .await?
        .map(drop)
        .ok_or(StoreError::OrganizationNotFound)
    }
}
