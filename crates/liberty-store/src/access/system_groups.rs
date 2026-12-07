//! Projected `system.group` documents over `public.roles` and
//! `public.memberships`. Human review: grants.
//!
//! `_.groups.<role_name>` documents are read-path virtual projections directly
//! from `public.roles` + `public.memberships` in a single PostgreSQL 18 query
//! (`LEFT JOIN` + `array_agg` — zero N+1). Clients cannot write `_.groups.*`.

use liberty_core::{ProjectId, UserId};
use serde::Serialize;
use sqlx::PgExecutor;

use crate::pool::{MapQueryExt as _, TrackedPool};

use super::roles::{StoredGrant, decode_stored_grants};
use crate::catalog::decode;
use crate::documents::DocumentBody;
use crate::error::StoreError;

/// Document id prefix of every projected `system.group` document.
pub const SYSTEM_GROUP_ID_PREFIX: &str = "_.groups.";

/// What an operator does about `system.group` documents a bulk import
/// read and left out (`liberty seed`, `liberty import`): the store
/// projects them from roles and memberships.
pub const PROJECTED_GROUPS_HINT: &str = "Liberty projects them from its roles; recreate them \
     with `liberty role` and `liberty member`";

/// The `_type` of every projected `system.group` document.
pub const SYSTEM_GROUP_TYPE: &str = "system.group";

/// Whether `id` names a projected `system.group` document (`_.groups.*`).
///
/// Single source of truth for rejecting client mutations/writes to
/// `_.groups.*` documents.
pub fn is_system_group_id(id: &str) -> bool {
    id.starts_with(SYSTEM_GROUP_ID_PREFIX)
}

/// Builds the projected document id `_.groups.<role_name>`.
pub fn system_group_id(role_name: &str) -> String {
    format!("{SYSTEM_GROUP_ID_PREFIX}{role_name}")
}

/// Extracts `<role_name>` from `_.groups.<role_name>`, if `id` is a valid
/// system group document id with a non-empty role name.
pub fn role_name_from_system_group_id(id: &str) -> Option<&str> {
    id.strip_prefix(SYSTEM_GROUP_ID_PREFIX)
        .filter(|role| !role.is_empty())
}

/// Refuses client writes targeting a `_.groups.*` system group document.
pub fn reject_system_group_write(id: &str) -> Result<(), StoreError> {
    if is_system_group_id(id) {
        return Err(StoreError::InvalidDocument {
            id: id.to_owned(),
            reason: "system.group documents (_.groups.*) are read-only projections and cannot be written by clients".to_owned(),
        });
    }
    Ok(())
}

/// `system.group` projection queries on
/// [`AccessCatalog::system_groups`](super::AccessCatalog::system_groups).
#[derive(Debug, Clone, Copy)]
pub struct SystemGroups<'c> {
    pool: &'c TrackedPool,
}

/// One projected `_.groups.<role_name>` row (`_type: "system.group"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemGroupRow {
    /// Projected document id (`_.groups.<role_name>`).
    pub id: String,
    /// Role name (`<role_name>`).
    pub role_name: String,
    /// Display title of the role.
    pub title: String,
    /// Raw JSON array of grant objects (`[{filter, permissions}]`).
    pub grants_json: String,
    /// Decoded grant rules belonging to the role.
    pub grants: Vec<StoredGrant>,
    /// User ids holding this role in the project, ordered by user id.
    pub members: Vec<UserId>,
}

#[derive(Serialize)]
struct ProjectedGroupDocument<'a> {
    _id: &'a str,
    _type: &'static str,
    grants: &'a [StoredGrant],
    members: Vec<&'a str>,
}

impl SystemGroupRow {
    /// Renders this projected row as a [`DocumentBody`] matching Sanity's
    /// `system.group` wire shape (`_id`, `_type`, `grants`, `members`).
    pub fn to_document_body(&self) -> Result<DocumentBody, StoreError> {
        let doc = ProjectedGroupDocument {
            _id: &self.id,
            _type: SYSTEM_GROUP_TYPE,
            grants: &self.grants,
            members: self.members.iter().map(UserId::as_str).collect(),
        };
        let json = serde_json::to_string(&doc).map_err(|error| StoreError::InvalidDocument {
            id: self.id.clone(),
            reason: format!("cannot serialize system.group document: {error}"),
        })?;
        DocumentBody::from_json(json)
    }
}

struct ProjectedRow {
    role_name: String,
    title: String,
    grants: String,
    members: Vec<String>,
}

impl TryFrom<ProjectedRow> for SystemGroupRow {
    type Error = StoreError;

    fn try_from(row: ProjectedRow) -> Result<Self, Self::Error> {
        let grants = decode_stored_grants("roles.grants", &row.grants)?;
        let members = row
            .members
            .into_iter()
            .map(|raw| decode("memberships.user_id", raw))
            .collect::<Result<Vec<UserId>, _>>()?;
        let id = system_group_id(&row.role_name);
        Ok(Self {
            id,
            role_name: row.role_name,
            title: row.title,
            grants_json: row.grants,
            grants,
            members,
        })
    }
}

impl<'c> SystemGroups<'c> {
    pub(crate) fn new(pool: &'c TrackedPool) -> Self {
        Self { pool }
    }

    /// Lists every projected `system.group` document for `project` in one
    /// query, ordered by role name with each group's members ordered by user id.
    pub async fn list_for_project(
        &self,
        project: &ProjectId,
    ) -> Result<Vec<SystemGroupRow>, StoreError> {
        list_for_project_on(self.pool, project).await
    }

    /// Fetches one projected `system.group` document for `(project, role_name)`.
    pub async fn get(
        &self,
        project: &ProjectId,
        role_name: &str,
    ) -> Result<Option<SystemGroupRow>, StoreError> {
        let mut rows = project_groups_on(self.pool, project, Some(role_name)).await?;
        Ok(rows.pop())
    }
}

/// Runs the single-query `system.group` projection on any executor (pool or
/// active snapshot transaction).
pub(crate) async fn list_for_project_on<'e>(
    executor: impl PgExecutor<'e>,
    project: &ProjectId,
) -> Result<Vec<SystemGroupRow>, StoreError> {
    project_groups_on(executor, project, None).await
}

async fn project_groups_on<'e>(
    executor: impl PgExecutor<'e>,
    project: &ProjectId,
    role_name: Option<&str>,
) -> Result<Vec<SystemGroupRow>, StoreError> {
    sqlx::query_as!(
        ProjectedRow,
        r#"SELECT r.role_name,
                  r.title,
                  r.grants,
                  COALESCE(
                    array_agg(m.user_id ORDER BY m.user_id)
                      FILTER (WHERE m.user_id IS NOT NULL),
                    ARRAY[]::text[]
                  ) AS "members!: Vec<String>"
           FROM public.roles r
           LEFT JOIN public.memberships m
             ON m.project_id = r.project_id AND m.role_name = r.role_name
           WHERE r.project_id = $1 AND ($2::text IS NULL OR r.role_name = $2)
           GROUP BY r.project_id, r.role_name, r.title, r.grants
           ORDER BY r.role_name"#,
        project.as_str(),
        role_name,
    )
    .fetch_decoded_all(executor)
    .await
}

#[cfg(test)]
mod tests {
    use super::{
        SYSTEM_GROUP_TYPE, is_system_group_id, reject_system_group_write,
        role_name_from_system_group_id, system_group_id,
    };
    use crate::error::StoreError;

    #[test]
    fn system_group_id_helpers_recognize_and_reject_writes() {
        assert_eq!(system_group_id("editor"), "_.groups.editor");
        assert!(is_system_group_id("_.groups.editor"));
        assert!(is_system_group_id("_.groups.custom-role"));
        assert!(!is_system_group_id("_.releases.r1"));
        assert!(!is_system_group_id("drafts.a"));
        assert_eq!(
            role_name_from_system_group_id("_.groups.viewer"),
            Some("viewer")
        );
        assert_eq!(role_name_from_system_group_id("_.groups."), None);
        assert_eq!(SYSTEM_GROUP_TYPE, "system.group");

        assert!(matches!(
            reject_system_group_write("_.groups.administrator"),
            Err(StoreError::InvalidDocument { ref id, .. }) if id == "_.groups.administrator"
        ));
        assert!(reject_system_group_write("post-1").is_ok());
    }
}
