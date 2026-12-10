//! Project content access from a freshly authenticated principal. Management
//! roles, instance standing and organization membership confer no access here.
//! Human review required for authentication and project isolation.

use liberty_auth::{AuthError, Identity};
use liberty_core::{Clock as _, ProjectId};
use liberty_store::{Store, SystemClock};

use super::Authenticated;

/// A single-use content identity for one project. It is not a credential
/// or evidence of remote consent. Resolve it anew for each operation.
pub struct ProjectIdentity {
    project: ProjectId,
    identity: Identity,
}

impl Authenticated {
    /// Resolve only a current direct membership. The transport must already
    /// have authenticated this request and restricted the selected project.
    /// No match includes removed memberships, disabled users and expired robots.
    pub async fn project_identity(
        &self,
        store: &Store,
        project: &ProjectId,
    ) -> Result<Option<ProjectIdentity>, AuthError> {
        if self.granted_project().is_some_and(|id| id != project) {
            return Ok(None);
        }
        let now = SystemClock.timestamp()?;
        let member = store
            .access()
            .direct_project_member(self.principal().clone(), project, now)
            .await
            .map_err(AuthError::Lookup)?;
        let Some(member) = member else {
            return Ok(None);
        };
        Ok(Some(ProjectIdentity {
            project: project.clone(),
            identity: Identity::from_direct_member(member)?,
        }))
    }
}

impl ProjectIdentity {
    /// The author id (`txn_docs.author`) recorded when this identity commits.
    pub fn author_id(&self) -> Option<&str> {
        self.identity.user_id()
    }

    /// Consume this proof at the content service boundary, checking the
    /// target project before resolving dataset grants.
    pub fn into_identity_for(self, target: &ProjectId) -> Result<Identity, AuthError> {
        if self.project != *target {
            return Err(AuthError::SessionNotFound);
        }
        Ok(self.identity)
    }
}
