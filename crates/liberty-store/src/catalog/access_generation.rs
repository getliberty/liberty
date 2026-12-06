//! [`AccessGeneration`]: how often who holds which role in a project has
//! changed (`projects.access_generation`, bumped by the triggers of
//! migration 0114 in the statement that changes a membership or robot
//! membership). API nodes poll it for the projects they cached credentials
//! of, and reload a credential cached before the project's generation
//! moved (decision 2026-12-17-membership-revocation). They poll
//! [`Catalog::live_sessions`] beside it for the sessions they cached, so a
//! revoked session or a disabled user stops the same way (decision
//! 2026-12-17-session-revocation). Unscoped by design: the data plane
//! authenticates on any project host it serves.

use liberty_core::ProjectId;
use uuid::Uuid;

use super::Catalog;
use crate::error::StoreError;

/// A project's access generation. Generations only grow, so a larger one
/// is newer; equal generations mean the same role holders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccessGeneration(i64);

impl AccessGeneration {
    /// The generation `generation` (`projects.access_generation`).
    pub const fn new(generation: i64) -> Self {
        Self(generation)
    }

    /// The stored number.
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl Catalog {
    /// The access generation of each stored project among `projects`, in
    /// one statement (an index lookup per project); a project that does
    /// not exist is left out.
    pub async fn access_generations(
        &self,
        projects: &[ProjectId],
    ) -> Result<Vec<(ProjectId, AccessGeneration)>, StoreError> {
        self.project_generations(projects, |access, _| AccessGeneration::new(access))
            .await
    }

    /// Reads both generation counters of each stored project among `projects`
    /// in one statement (one primary-key lookup per project) and projects the
    /// caller's counter via `pick`.
    pub(super) async fn project_generations<G>(
        &self,
        projects: &[ProjectId],
        pick: impl Fn(i64, i64) -> G,
    ) -> Result<Vec<(ProjectId, G)>, StoreError> {
        let ids: Vec<&str> = projects.iter().map(ProjectId::as_str).collect();
        let rows = sqlx::query!(
            "SELECT project_id, access_generation, cors_generation
             FROM projects
             WHERE project_id = ANY($1)",
            &ids as &[&str],
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let project = super::decode("projects.project_id", row.project_id)?;
                Ok((project, pick(row.access_generation, row.cors_generation)))
            })
            .collect()
    }

    /// The sessions among `sessions` that still authenticate, in one
    /// statement (a primary-key lookup per session and one per user): not
    /// revoked, and their user exists and is not disabled. A session left
    /// out was revoked, deleted or belongs to a disabled or deleted user.
    /// Expiry is not checked here: the caches compare `expires_at` with
    /// their own clock on every hit.
    pub async fn live_sessions(&self, sessions: &[Uuid]) -> Result<Vec<Uuid>, StoreError> {
        Ok(sqlx::query_scalar!(
            "SELECT s.session_id FROM public.sessions s
             JOIN public.users u ON u.user_id = s.user_id
             WHERE s.session_id = ANY($1) AND s.revoked_at IS NULL AND u.disabled_at IS NULL",
            sessions,
        )
        .fetch_all(&self.pool)
        .await?)
    }
}
