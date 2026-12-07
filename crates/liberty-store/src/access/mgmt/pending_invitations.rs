//! How many invitations each project has pending (`GET /projects` reads it
//! as `pendingInvites`): one statement for any number of projects, over the
//! partial index of pending invitations. Pending is neither accepted nor
//! revoked, as the Sanity CLI counts it.

use std::collections::HashMap;

use liberty_core::ProjectId;

use super::invitations::Invitations;
use crate::catalog::decode;
use crate::error::StoreError;

/// The pending invitation counts of the projects one
/// [`Invitations::pending_counts`] asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingInvitations(HashMap<ProjectId, u32>);

impl PendingInvitations {
    /// How many invitations `project` has pending: a project the statement
    /// returned no row for has none.
    pub fn of(&self, project: &ProjectId) -> u32 {
        match self.0.get(project) {
            Some(count) => *count,
            None => 0,
        }
    }
}

impl Invitations<'_> {
    /// The pending invitation counts of `projects`.
    pub async fn pending_counts(
        &self,
        projects: &[ProjectId],
    ) -> Result<PendingInvitations, StoreError> {
        let ids: Vec<&str> = projects.iter().map(ProjectId::as_str).collect();
        let rows = sqlx::query!(
            r#"SELECT project_id, count(*) AS "pending!"
               FROM public.invitations
               WHERE project_id = ANY($1)
                 AND accepted_at IS NULL AND revoked_at IS NULL
               GROUP BY project_id"#,
            &ids as &[&str],
        )
        .fetch_all(self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let count =
                    u32::try_from(row.pending).map_err(|error| StoreError::InvalidStoredValue {
                        column: "invitations.count",
                        reason: error.to_string(),
                        value: row.pending.to_string(),
                    })?;
                Ok((decode("invitations.project_id", row.project_id)?, count))
            })
            .collect::<Result<_, _>>()
            .map(PendingInvitations)
    }
}
