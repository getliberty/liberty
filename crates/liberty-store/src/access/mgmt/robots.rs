//! Robot tokens (`public.robots`, migration `0024_access.sql`; task MF2).
//! Only the 32-byte SHA-256 digest of each robot secret is stored. Human
//! review: auth.

use std::fmt;

use crate::pool::{MapQueryExt as _, TrackedPool};
use liberty_core::{RobotId, Timestamp};
use time::OffsetDateTime;

use super::robot_draft::debug_draft;
use super::robot_memberships::RobotResourceKind;
use crate::access::error::{AccessError, timestamp};
use crate::catalog::decode;
use crate::error::StoreError;
use crate::sqlstate::{constraint_name, is_foreign_key_violation, is_unique_violation};

/// Robot operations on [`AccessCatalog::robots`](crate::AccessCatalog::robots).
#[derive(Debug, Clone, Copy)]
pub struct Robots<'c> {
    pool: &'c TrackedPool,
}

/// A stored robot row from `public.robots`, never carrying its token digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRobot {
    /// Robot identifier (`robots.robot_id`).
    pub id: RobotId,
    /// Human-readable label.
    pub label: String,
    /// Actor that created the robot.
    pub created_by: String,
    /// When the robot was created.
    pub created_at: Timestamp,
    /// Expiry instant (`None` means never expires).
    pub expires_at: Option<Timestamp>,
    /// Last recorded authentication time.
    pub last_used_at: Option<Timestamp>,
    /// Whether the robot is managed by a project or an organization.
    pub managed_by_kind: RobotResourceKind,
    /// The managing project or organization id.
    pub managed_by_id: String,
}

/// Input to create a robot in `public.robots`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NewRobot<'a> {
    /// Robot identifier.
    pub id: &'a RobotId,
    /// Human-readable label.
    pub label: &'a str,
    /// 32-byte SHA-256 digest of the robot secret.
    pub token_sha256: &'a [u8; 32],
    /// Actor creating the robot.
    pub created_by: &'a str,
    /// Optional expiry instant (`None` = never expires).
    pub expires_at: Option<Timestamp>,
    /// Whether managed by a project or organization.
    pub managed_by_kind: RobotResourceKind,
    /// Managing project or organization id.
    pub managed_by_id: &'a str,
}

/// Never prints the token digest.
impl fmt::Debug for NewRobot<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown = (self.id, self.label, self.created_by, self.expires_at);
        debug_draft(f, "NewRobot", shown)
            .field("managed_by_kind", &self.managed_by_kind)
            .field("managed_by_id", &self.managed_by_id)
            .finish()
    }
}

struct RobotRow {
    robot_id: String,
    label: String,
    created_by: String,
    created_at: OffsetDateTime,
    expires_at: Option<OffsetDateTime>,
    last_used_at: Option<OffsetDateTime>,
    managed_by_kind: String,
    managed_by_id: String,
}

impl TryFrom<RobotRow> for StoredRobot {
    type Error = StoreError;

    fn try_from(row: RobotRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: decode("robots.robot_id", row.robot_id)?,
            label: row.label,
            created_by: row.created_by,
            created_at: timestamp("robots.created_at", row.created_at)?,
            expires_at: row
                .expires_at
                .map(|at| timestamp("robots.expires_at", at))
                .transpose()?,
            last_used_at: row
                .last_used_at
                .map(|at| timestamp("robots.last_used_at", at))
                .transpose()?,
            managed_by_kind: RobotResourceKind::parse(
                "robots.managed_by_kind",
                &row.managed_by_kind,
            )?,
            managed_by_id: row.managed_by_id,
        })
    }
}

impl<'c> Robots<'c> {
    pub(crate) fn new(pool: &'c TrackedPool) -> Self {
        Self { pool }
    }

    /// Inserts a new robot, persisting only its 32-byte SHA-256 token digest.
    pub async fn create(&self, robot: NewRobot<'_>) -> Result<StoredRobot, AccessError> {
        let expires_at = robot.expires_at.map(Timestamp::to_offset_date_time);
        let row = sqlx::query_as!(
            RobotRow,
            "INSERT INTO public.robots (
               robot_id, label, token_sha256, created_by, expires_at,
               managed_by_kind, managed_by_id
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             RETURNING robot_id, label, created_by, created_at, expires_at,
                       last_used_at, managed_by_kind, managed_by_id",
            robot.id.as_str(),
            robot.label,
            &robot.token_sha256[..],
            robot.created_by,
            expires_at,
            robot.managed_by_kind.as_str(),
            robot.managed_by_id,
        )
        .fetch_one(self.pool)
        .await
        .map_err(|error| map_robot_create_error(error, robot.id, robot.managed_by_id))?;
        Ok(StoredRobot::try_from(row)?)
    }

    /// Looks up a robot by id (`robots_pkey`).
    pub async fn find_by_id(&self, id: &RobotId) -> Result<Option<StoredRobot>, StoreError> {
        sqlx::query_as!(
            RobotRow,
            "SELECT robot_id, label, created_by, created_at, expires_at,
                    last_used_at, managed_by_kind, managed_by_id
             FROM public.robots
             WHERE robot_id = $1",
            id.as_str(),
        )
        .fetch_decoded_optional(self.pool)
        .await
    }

    /// Looks up any robot by its token's SHA-256 digest (`robots_token_sha256_key`),
    /// including expired rows.
    pub async fn find_by_digest(
        &self,
        sha256: &[u8; 32],
    ) -> Result<Option<StoredRobot>, StoreError> {
        sqlx::query_as!(
            RobotRow,
            "SELECT robot_id, label, created_by, created_at, expires_at,
                    last_used_at, managed_by_kind, managed_by_id
             FROM public.robots
             WHERE token_sha256 = $1",
            &sha256[..],
        )
        .fetch_decoded_optional(self.pool)
        .await
    }

    /// Looks up a live (unexpired) robot by its token's SHA-256 digest at
    /// `now` (`liberty_sql.live_robot`, migration 0125, inlined).
    pub async fn find_active_by_digest(
        &self,
        sha256: &[u8; 32],
        now: Timestamp,
    ) -> Result<Option<StoredRobot>, StoreError> {
        sqlx::query_as!(
            RobotRow,
            r#"SELECT r.robot_id AS "robot_id!", r.label AS "label!",
                      r.created_by AS "created_by!", r.created_at AS "created_at!",
                      r.expires_at, r.last_used_at,
                      r.managed_by_kind AS "managed_by_kind!",
                      r.managed_by_id AS "managed_by_id!"
               FROM liberty_sql.live_robot($1, $2) r"#,
            &sha256[..],
            now.to_offset_date_time(),
        )
        .fetch_decoded_optional(self.pool)
        .await
    }

    /// Lists robots managed by `(kind, managed_by_id)` ordered by creation time
    /// and id (`robots_managed_by` index).
    pub async fn list_managed_by(
        &self,
        kind: RobotResourceKind,
        managed_by_id: &str,
    ) -> Result<Vec<StoredRobot>, StoreError> {
        sqlx::query_as!(
            RobotRow,
            "SELECT robot_id, label, created_by, created_at, expires_at,
                    last_used_at, managed_by_kind, managed_by_id
             FROM public.robots
             WHERE managed_by_kind = $1 AND managed_by_id = $2
             ORDER BY created_at, robot_id",
            kind.as_str(),
            managed_by_id,
        )
        .fetch_decoded_all(self.pool)
        .await
    }

    /// Replaces the stored token SHA-256 digest for `id` once the projects it
    /// holds a role in are locked (migration 0119, which moves their access
    /// generations); returns whether the robot existed.
    pub async fn rotate_digest(
        &self,
        id: &RobotId,
        new_sha256: &[u8; 32],
    ) -> Result<bool, AccessError> {
        let updated = sqlx::query_scalar!(
            "WITH locked AS (SELECT liberty_sql.lock_robot_access_projects(ARRAY[$1]))
             UPDATE public.robots r SET token_sha256 = $2 FROM locked
             WHERE r.robot_id = $1 RETURNING r.robot_id",
            id.as_str(),
            &new_sha256[..],
        )
        .fetch_optional(self.pool)
        .await
        .map_err(|error| map_robot_write_error(error, id))?;
        Ok(updated.is_some())
    }

    /// Deletes robot `id` (cascading to `robot_memberships`) once its
    /// projects are locked; returns whether a row was deleted.
    pub async fn delete(&self, id: &RobotId) -> Result<bool, StoreError> {
        let deleted = sqlx::query_scalar!(
            "WITH locked AS (SELECT liberty_sql.lock_robot_access_projects(ARRAY[$1]))
             DELETE FROM public.robots r USING locked
             WHERE r.robot_id = $1 RETURNING r.robot_id",
            id.as_str(),
        )
        .fetch_optional(self.pool)
        .await?;
        Ok(deleted.is_some())
    }

    /// Updates `last_used_at = now()` for every robot id in `ids` in one
    /// statement.
    pub async fn touch(&self, ids: &[RobotId]) -> Result<(), StoreError> {
        if ids.is_empty() {
            return Ok(());
        }
        let raw_ids: Vec<&str> = ids.iter().map(RobotId::as_str).collect();
        sqlx::query!(
            "UPDATE public.robots SET last_used_at = now() WHERE robot_id = ANY($1::text[])",
            &raw_ids as &[&str],
        )
        .execute(self.pool)
        .await?;
        Ok(())
    }
}

fn map_robot_create_error(error: sqlx::Error, id: &RobotId, managed_by_id: &str) -> AccessError {
    if is_foreign_key_violation(&error) {
        match constraint_name(&error) {
            Some("robots_managed_by_project_fkey") => {
                if let Ok(project) = managed_by_id.parse() {
                    return AccessError::ProjectNotFound(project);
                }
            }
            Some("robots_managed_by_organization_fkey") => {
                if let Ok(org) = managed_by_id.parse() {
                    return AccessError::OrganizationNotFound(org);
                }
            }
            _ => {}
        }
    }
    map_robot_write_error(error, id)
}

fn map_robot_write_error(error: sqlx::Error, id: &RobotId) -> AccessError {
    if is_unique_violation(&error) {
        match constraint_name(&error) {
            Some("robots_pkey") => return AccessError::RobotExists(id.clone()),
            Some("robots_token_sha256_key") => return AccessError::RobotDigestExists,
            _ => {}
        }
    }
    AccessError::from(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_token_digest() {
        let id: RobotId = "rob-1".parse().unwrap();
        let digest = [0x5a_u8; 32];
        let robot = NewRobot {
            id: &id,
            label: "ci",
            token_sha256: &digest,
            created_by: "alice",
            expires_at: None,
            managed_by_kind: RobotResourceKind::Project,
            managed_by_id: "p1",
        };
        let shown = format!("{robot:?}");
        assert!(shown.contains("<redacted>"));
        assert!(!shown.contains("90"));
    }
}
