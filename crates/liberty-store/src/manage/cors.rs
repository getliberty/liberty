//! CORS origins of the scope's projects. Adding or deleting one bumps the
//! project's `cors_generation` in the same statement, which API nodes
//! compare to revalidate their origin cache (task MX3; the unscoped reads
//! the cache makes are `Catalog::project_cors` and
//! `Catalog::cors_generations`). Origins arrive normalised (task MC1); the
//! store compares them as stored.
//!
//! **Lock order: the project row, then the origin.** Both writes update the
//! project first (the `bumped` CTE) and touch `cors_origins` only through
//! its row, so a concurrent add and delete on one project queue on the
//! project row instead of deadlocking.

use liberty_core::{CorsOriginId, KeyColumnBounds, ProjectId, Timestamp};
use sqlx::{Connection, PgConnection};
use time::OffsetDateTime;

use super::savepoint::{Refusal, settle};
use super::scope::{ManageCatalog, TenantScope, joined};
use crate::error::StoreError;

/// How many times a project's origins have changed: every add and delete
/// counts one, in the statement that makes it. Equal generations mean the
/// same origins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CorsGeneration(i64);

/// A project's origins, oldest first, and the generation they were read
/// at (one statement, so one snapshot).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectCors {
    /// The generation of `origins`.
    pub generation: CorsGeneration,
    /// The origins.
    pub origins: Vec<CorsOriginRow>,
}

impl CorsGeneration {
    /// The generation `generation` (`projects.cors_generation`).
    pub const fn new(generation: i64) -> Self {
        Self(generation)
    }
}

/// A stored CORS origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorsOriginRow {
    /// Its id (Sanity answers it as a number).
    pub id: CorsOriginId,
    /// The origin, as stored.
    pub origin: String,
    /// Whether requests from it may carry credentials.
    pub allow_credentials: bool,
    /// When it was added.
    pub created_at: Timestamp,
}

impl ManageCatalog {
    /// The origins of `project`, oldest first; [`StoreError::ProjectNotFound`]
    /// when the project is missing or outside the scope.
    pub async fn cors_origins(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
    ) -> Result<Vec<CorsOriginRow>, StoreError> {
        Self::cors_among(conn, &scope.project_ids(), project)
            .await
            .map(|cors| cors.origins)
    }

    /// The origins of `project` among `ids` and their generation;
    /// [`StoreError::ProjectNotFound`] when `ids` does not hold it or it is
    /// missing. The one statement of both the scoped list and the API's
    /// unscoped cache load (`Catalog::project_cors`).
    pub(crate) async fn cors_among(
        conn: &mut PgConnection,
        ids: &[&str],
        project: &ProjectId,
    ) -> Result<ProjectCors, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT p.cors_generation, c.cors_id AS "cors_id?", c.origin AS "origin?",
                      c.allow_credentials AS "allow_credentials?", c.created_at AS "created_at?"
               FROM projects p
               LEFT JOIN cors_origins c ON c.project_id = p.project_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2
               ORDER BY c.cors_id"#,
            ids as &[&str],
            project.as_ref(),
        )
        .fetch_all(&mut *conn)
        .await?;
        let generation = rows
            .first()
            .map(|row| CorsGeneration(row.cors_generation))
            .ok_or(StoreError::ProjectNotFound)?;
        let origins = rows
            .into_iter()
            .filter(|row| row.cors_id.is_some())
            .map(|row| {
                CorsOriginRow::try_from(StoredOrigin {
                    cors_id: joined("cors_origins.cors_id", row.cors_id)?,
                    origin: joined("cors_origins.origin", row.origin)?,
                    allow_credentials: joined(
                        "cors_origins.allow_credentials",
                        row.allow_credentials,
                    )?,
                    created_at: joined("cors_origins.created_at", row.created_at)?,
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(ProjectCors {
            generation,
            origins,
        })
    }

    /// Locks `project` for a CORS change (the module's lock order: the
    /// project row first) and reads origin `id`'s key, the identity a
    /// delete confirmation is bound to; `None` when the project has no
    /// such origin or is missing or outside the scope. Origin ids are
    /// never reused, so the key alone names the row.
    pub async fn lock_cors_origin(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: CorsOriginId,
    ) -> Result<Option<i64>, StoreError> {
        Ok(sqlx::query_scalar!(
            "SELECT c.cors_id
             FROM projects p
             JOIN cors_origins c ON c.project_id = p.project_id
             WHERE p.project_id = ANY($1) AND p.project_id = $2 AND c.cors_id = $3
             FOR NO KEY UPDATE OF p",
            &scope.project_ids() as &[&str],
            project.as_ref(),
            id.into_inner(),
        )
        .fetch_optional(conn)
        .await?)
    }

    /// Adds `origin` to `project`, allowing requests from it to carry
    /// `credentials`; [`StoreError::CorsOriginTooLong`] when `origin` exceeds
    /// [`KeyColumnBounds::MAX_CORS_ORIGIN_BYTES`] (checked before any SQL so
    /// an over-long value cannot hit PostgreSQL's B-tree key limit),
    /// [`StoreError::CorsOriginExists`] when the project lists it already,
    /// [`StoreError::ProjectNotFound`] when the project is outside the scope.
    /// A refusal rolls back only this statement (a savepoint): `conn`'s
    /// transaction stays usable.
    pub async fn add_cors_origin(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        origin: &str,
        credentials: bool,
    ) -> Result<CorsOriginRow, StoreError> {
        let max = KeyColumnBounds::MAX_CORS_ORIGIN_BYTES;
        if origin.len() > max {
            return Err(StoreError::CorsOriginTooLong {
                len: origin.len(),
                max,
            });
        }
        let mut savepoint = conn.begin().await?;
        let added = sqlx::query_as!(
            StoredOrigin,
            "WITH bumped AS (
               UPDATE projects p SET cors_generation = p.cors_generation + 1
               WHERE p.project_id = ANY($1) AND p.project_id = $2
               RETURNING p.project_id)
             INSERT INTO cors_origins (project_id, origin, allow_credentials)
             SELECT bumped.project_id, $3, $4 FROM bumped
             RETURNING cors_id, origin, allow_credentials, created_at",
            &scope.project_ids() as &[&str],
            project.as_ref(),
            origin,
            credentials,
        )
        .fetch_optional(&mut *savepoint)
        .await;
        match settle(savepoint, added).await? {
            Ok(Some(row)) => row.try_into(),
            Ok(None) | Err(Refusal::ParentGone) => Err(StoreError::ProjectNotFound),
            Err(Refusal::Taken(_)) => Err(StoreError::CorsOriginExists(origin.to_owned())),
        }
    }

    /// Deletes origin `id` of `project`; [`StoreError::CorsOriginNotFound`]
    /// when the project has no such origin or is missing or outside the
    /// scope.
    pub async fn delete_cors_origin(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: CorsOriginId,
    ) -> Result<(), StoreError> {
        // The project row is locked first (see the module's lock order):
        // `bumped` updates it, and the delete reaches the origin only
        // through `bumped`'s row.
        let deleted = sqlx::query!(
            "WITH bumped AS (
               UPDATE projects p SET cors_generation = p.cors_generation + 1
               WHERE p.project_id = ANY($1) AND p.project_id = $2
                 AND EXISTS (SELECT 1 FROM cors_origins c
                             WHERE c.project_id = p.project_id AND c.cors_id = $3)
               RETURNING p.project_id)
             DELETE FROM cors_origins c USING bumped
             WHERE c.project_id = bumped.project_id AND c.cors_id = $3",
            &scope.project_ids() as &[&str],
            project.as_ref(),
            id.into_inner(),
        )
        .execute(&mut *conn)
        .await?;
        if deleted.rows_affected() == 0 {
            return Err(StoreError::CorsOriginNotFound);
        }
        Ok(())
    }
}

/// A `cors_origins` row as read.
struct StoredOrigin {
    cors_id: i64,
    origin: String,
    allow_credentials: bool,
    created_at: OffsetDateTime,
}

impl TryFrom<StoredOrigin> for CorsOriginRow {
    type Error = StoreError;

    fn try_from(row: StoredOrigin) -> Result<Self, StoreError> {
        Ok(Self {
            id: CorsOriginId::try_from(row.cors_id).map_err(|error| {
                StoreError::InvalidStoredValue {
                    column: "cors_origins.cors_id",
                    value: row.cors_id.to_string(),
                    reason: error.to_string(),
                }
            })?,
            origin: row.origin,
            allow_credentials: row.allow_credentials,
            created_at: crate::access::timestamp("cors_origins.created_at", row.created_at)?,
        })
    }
}
