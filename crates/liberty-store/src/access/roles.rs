//! Per-project roles (`public.roles`, migration `0013_access.sql`; M5 Task G1).
//! Human review: grants, concurrency.
//!
//! Decodes `roles.grants` JSON inside `liberty-store` into [`StoredGrant`] so
//! `liberty-auth` never needs `serde_json`. Built-in roles (`builtin = true`)
//! cannot be overwritten or deleted, and custom role deletion locks the role
//! row `FOR UPDATE` and refuses if any membership references it so `ON DELETE
//! CASCADE` never silently wipes memberships.
//! - `grants`: serde boundary for stored grant rules.
//! - `titles`: project-scoped batch display lookups.

mod grants;
mod titles;

pub use grants::{StoredGrant, decode_stored_grants, encode_stored_grants};
use liberty_core::ProjectId;
use sqlx::Acquire as _;
pub use titles::{RoleTitleBytes, RoleTitles};

use crate::pool::TrackedPool;

use crate::catalog::decode;
use crate::error::StoreError;
use crate::sqlstate::is_foreign_key_violation;

/// Role operations on [`AccessCatalog::roles`](super::AccessCatalog::roles).
#[derive(Debug, Clone, Copy)]
pub struct Roles<'c> {
    pool: &'c TrackedPool,
}

/// A stored role row from `public.roles`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRole {
    /// Owning project.
    pub project: ProjectId,
    /// Role identifier (`roles.role_name`).
    pub name: String,
    /// Human-readable title (`roles.title`).
    pub title: String,
    /// Description (`roles.description`).
    pub description: String,
    /// Raw JSON array of grant objects (`[{filter, permissions}]`).
    pub grants_json: String,
    /// Decoded grant rules from `grants_json`.
    pub grants: Vec<StoredGrant>,
    /// Whether this row is one of the 5 seeded built-in roles.
    pub builtin: bool,
}

/// Input to create or update a custom role in `public.roles`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewRole<'a> {
    /// Owning project.
    pub project: &'a ProjectId,
    /// Role identifier (non-empty).
    pub name: &'a str,
    /// Human-readable title.
    pub title: &'a str,
    /// Description.
    pub description: &'a str,
    /// JSON array of grant objects (`[{filter, permissions}]`).
    pub grants_json: &'a str,
}

struct RoleRow {
    project_id: String,
    role_name: String,
    title: String,
    description: String,
    grants: String,
    builtin: bool,
}

impl TryFrom<RoleRow> for StoredRole {
    type Error = StoreError;

    fn try_from(row: RoleRow) -> Result<Self, Self::Error> {
        let project = decode("roles.project_id", row.project_id)?;
        let grants = decode_stored_grants("roles.grants", &row.grants)?;
        Ok(Self {
            project,
            name: row.role_name,
            title: row.title,
            description: row.description,
            grants_json: row.grants,
            grants,
            builtin: row.builtin,
        })
    }
}

impl<'c> Roles<'c> {
    pub(crate) fn new(pool: &'c TrackedPool) -> Self {
        Self { pool }
    }

    /// Looks up one role of `project`. Keep scalar equality for the
    /// single-row index plan even when PostgreSQL caches a generic plan.
    pub async fn find(
        &self,
        project: &ProjectId,
        name: &str,
    ) -> Result<Option<StoredRole>, StoreError> {
        let row = sqlx::query_as!(
            RoleRow,
            "SELECT project_id, role_name, title, description, grants, builtin
             FROM public.roles
             WHERE project_id = $1 AND role_name = $2",
            project.as_str(),
            name,
        )
        .fetch_optional(self.pool)
        .await?;
        row.map(StoredRole::try_from).transpose()
    }

    /// Fetch each requested role of `project` once, in unspecified order.
    /// Missing names are omitted. Invalid grants fail the whole lookup.
    /// One composite-key query for nonempty input, then O(returned grant bytes)
    /// decoding through the same validation as [`Self::find`].
    pub async fn find_many(
        &self,
        project: &ProjectId,
        names: &[&str],
    ) -> Result<Vec<StoredRole>, StoreError> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query_as!(
            RoleRow,
            "SELECT project_id, role_name, title, description, grants, builtin
             FROM public.roles
             WHERE project_id = $1 AND role_name = ANY($2::text[])",
            project.as_str(),
            names as &[&str],
        )
        .fetch_all(self.pool)
        .await?;
        rows.into_iter().map(StoredRole::try_from).collect()
    }

    /// Lists every role of `project`, ordered by role name.
    pub async fn list_for_project(
        &self,
        project: &ProjectId,
    ) -> Result<Vec<StoredRole>, StoreError> {
        let rows = sqlx::query_as!(
            RoleRow,
            "SELECT project_id, role_name, title, description, grants, builtin
             FROM public.roles
             WHERE project_id = $1
             ORDER BY role_name",
            project.as_str(),
        )
        .fetch_all(self.pool)
        .await?;
        rows.into_iter().map(StoredRole::try_from).collect()
    }

    /// Creates or replaces a custom role in `project`.
    ///
    /// Refuses built-in roles ([`StoreError::CannotModifyBuiltinRole`]), missing
    /// projects ([`StoreError::ProjectNotFound`]), and malformed grant JSON
    /// ([`StoreError::InvalidStoredValue`]).
    pub async fn upsert_custom(&self, role: NewRole<'_>) -> Result<StoredRole, StoreError> {
        let grants = decode_stored_grants("roles.grants", role.grants_json)?;
        let canonical = encode_stored_grants(&grants)?;
        let row = sqlx::query_as!(
            RoleRow,
            "INSERT INTO public.roles (project_id, role_name, title, description, grants, builtin)
             VALUES ($1, $2, $3, $4, $5, false)
             ON CONFLICT (project_id, role_name) DO UPDATE
               SET title = EXCLUDED.title,
                   description = EXCLUDED.description,
                   grants = EXCLUDED.grants
               WHERE NOT public.roles.builtin
             RETURNING project_id, role_name, title, description, grants, builtin",
            role.project.as_str(),
            role.name,
            role.title,
            role.description,
            canonical,
        )
        .fetch_optional(self.pool)
        .await
        .map_err(|error| {
            if is_foreign_key_violation(&error) {
                StoreError::ProjectNotFound
            } else {
                StoreError::from(error)
            }
        })?;
        match row {
            Some(row) => StoredRole::try_from(row),
            None => Err(StoreError::CannotModifyBuiltinRole {
                role_name: role.name.to_owned(),
            }),
        }
    }

    /// Deletes a custom role from `project`.
    ///
    /// Runs inside a transaction, locks the role row `FOR UPDATE` (blocking
    /// concurrent membership inserts referencing it), rejects missing roles
    /// ([`StoreError::RoleNotFound`]), built-in roles
    /// ([`StoreError::CannotModifyBuiltinRole`]), and roles still referenced by
    /// `public.memberships` ([`StoreError::RoleInUse`]) before deleting.
    pub async fn delete_custom(&self, project: &ProjectId, name: &str) -> Result<(), StoreError> {
        let mut conn = self.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let builtin = sqlx::query_scalar!(
            "SELECT builtin
             FROM public.roles
             WHERE project_id = $1 AND role_name = $2
             FOR UPDATE",
            project.as_str(),
            name,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(builtin) = builtin else {
            tx.rollback().await?;
            return Err(StoreError::RoleNotFound {
                role_name: name.to_owned(),
            });
        };
        if builtin {
            tx.rollback().await?;
            return Err(StoreError::CannotModifyBuiltinRole {
                role_name: name.to_owned(),
            });
        }
        let in_use = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                 SELECT 1 FROM public.memberships
                 WHERE project_id = $1 AND role_name = $2
               ) AS "in_use!""#,
            project.as_str(),
            name,
        )
        .fetch_one(&mut *tx)
        .await?;
        if in_use {
            tx.rollback().await?;
            return Err(StoreError::RoleInUse {
                role_name: name.to_owned(),
            });
        }
        sqlx::query!(
            "DELETE FROM public.roles
             WHERE project_id = $1 AND role_name = $2 AND NOT builtin",
            project.as_str(),
            name,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
