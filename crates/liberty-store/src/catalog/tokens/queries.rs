//! SQL operations for [`Tokens`] over `public.robots` and
//! `public.robot_memberships`. Human review: auth.

use liberty_core::{ProjectId, RobotId, Timestamp};

use super::model::StoredToken;
use crate::access::{Robots, timestamp};
use crate::catalog::{Catalog, decode};
use crate::error::StoreError;

/// The token facade of [`Catalog::tokens`], backed by `public.robots`.
#[derive(Debug, Clone, Copy)]
pub struct Tokens<'c> {
    catalog: &'c Catalog,
}

impl Catalog {
    /// The robot-backed API tokens.
    pub fn tokens(&self) -> Tokens<'_> {
        Tokens { catalog: self }
    }
}

impl Tokens<'_> {
    /// Finds the active robot whose token hashes to `sha256` at `now`
    /// (`liberty_sql.live_robot`, migration 0125, inlined) with its roles
    /// on `project`: its direct project membership only. An organization role
    /// gives no project role, so the data plane and the management pipeline
    /// admit a robot alike (decision `2026-12-18-authorization-fixes`).
    pub async fn find_for_project(
        &self,
        sha256: &[u8; 32],
        project: &ProjectId,
        now: Timestamp,
    ) -> Result<Option<StoredToken>, StoreError> {
        let now_dt = now.to_offset_date_time();
        let Some(row) = sqlx::query!(
            r#"SELECT r.robot_id AS "robot_id!", r.label AS "label!",
                      r.expires_at, pm.role_names
               FROM liberty_sql.live_robot($1, $3) r
               JOIN public.robot_memberships pm
                 ON pm.robot_id = r.robot_id
                AND pm.resource_type = 'project'
                AND pm.resource_id = $2"#,
            &sha256[..],
            project.as_str(),
            now_dt,
        )
        .fetch_optional(&self.catalog.pool)
        .await?
        else {
            return Ok(None);
        };
        if row.role_names.is_empty() {
            return Ok(None);
        }
        Ok(Some(StoredToken {
            id: decode("robots.robot_id", row.robot_id)?,
            project: project.clone(),
            roles: row.role_names,
            label: row.label,
            expires_at: row
                .expires_at
                .map(|at| timestamp("robots.expires_at", at))
                .transpose()?,
        }))
    }

    /// Sets `last_used_at` to now for every robot in `ids` via [`Robots::touch`].
    pub async fn touch(&self, ids: &[RobotId]) -> Result<(), StoreError> {
        Robots::new(&self.catalog.pool).touch(ids).await
    }
}
