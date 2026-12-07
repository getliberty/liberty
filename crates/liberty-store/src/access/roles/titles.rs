//! Role display names for a set of memberships. No grant data or user details.
//! Human review: the project is part of every key, including the SQL join.

use std::collections::{HashMap, HashSet};

use liberty_core::ProjectId;

use super::Roles;
use crate::catalog::decode;
use crate::error::StoreError;

/// Maximum total UTF-8 bytes of distinct stored titles for one response.
#[derive(Debug, Clone, Copy)]
pub struct RoleTitleBytes(pub u32);

/// Titles from one statement, indexed by project and then role name.
#[derive(Debug, Default)]
pub struct RoleTitles(HashMap<ProjectId, HashMap<String, String>>);

impl RoleTitles {
    /// A role removed between membership and title reads has no stored title.
    pub fn get(&self, project: &ProjectId, name: &str) -> Option<&str> {
        self.0.get(project)?.get(name).map(String::as_str)
    }
}

impl Roles<'_> {
    /// Fetch only the requested pairs in O(distinct pairs + returned bytes)
    /// space. Empty requests need no connection. Missing keys are absent.
    /// If all titles together exceed the limit, PostgreSQL returns no title
    /// bytes and the entire batch is refused (`None`). The window counts
    /// the same rows the statement returns, even during concurrent renames.
    pub async fn titles<'a>(
        &self,
        keys: HashSet<(&'a ProjectId, &'a str)>,
        limit: RoleTitleBytes,
    ) -> Result<Option<RoleTitles>, StoreError> {
        let mut titles = RoleTitles::default();
        if keys.is_empty() {
            return Ok(Some(titles));
        }
        let (projects, names): (Vec<_>, Vec<_>) = keys
            .into_iter()
            .map(|(project, name)| (project.as_str(), name))
            .unzip();
        let rows = sqlx::query!(
            r#"SELECT r.project_id, r.role_name,
                    CASE WHEN sum(octet_length(r.title)) OVER () <= $3
                         THEN r.title END AS "title?"
             FROM unnest($1::text[], $2::text[]) AS requested(project_id, role_name)
             JOIN public.roles AS r USING (project_id, role_name)"#,
            &projects as &[&str],
            &names as &[&str],
            i64::from(limit.0),
        )
        .fetch_all(self.pool)
        .await?;
        for row in rows {
            let Some(title) = row.title else {
                // roles.title is NOT NULL. Only the budget guard yields NULL.
                return Ok(None);
            };
            let project = decode("roles.project_id", row.project_id)?;
            titles
                .0
                .entry(project)
                .or_default()
                .insert(row.role_name, title);
        }
        Ok(Some(titles))
    }
}
