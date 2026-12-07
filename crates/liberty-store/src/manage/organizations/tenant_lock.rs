//! The tenant lock a management change of an organization or a project
//! takes first, before it reads who calls (decision
//! `2026-12-18-authorization-fixes`): what the caller holds is then read
//! after every change committed before the lock, so a caller demoted or
//! removed while its call waited is refused. Management changes in one
//! tenant run one at a time.
//!
//! **Lock order:** the organization row, then its project rows. An
//! organization change takes its row `FOR NO KEY UPDATE`, as organization
//! member changes do, so it queues behind every change of its projects. A
//! project change shares its organization's row (`FOR SHARE`: the
//! organization's changes wait, other projects' do not), then takes the
//! project row `FOR NO KEY UPDATE` through `lock_access_projects`, the one
//! project lock of member changes and membership writers (migration 0116).
//!
//! **Unscoped:** the pipeline takes it before it can resolve the scope
//! (which needs the caller's memberships, read after the lock). It reads
//! nothing back, so a caller learns nothing of a tenant outside its scope:
//! the scope stage that follows answers it as missing.
//! Human review: transactions, concurrency.

use liberty_core::{OrganizationId, ProjectId};
use sqlx::PgConnection;

use crate::error::StoreError;
use crate::manage::ManageCatalog;

/// The tenant a management change acts on.
#[derive(Debug, Clone, Copy)]
pub enum ChangedTenant<'a> {
    /// An organization: its row, `FOR NO KEY UPDATE`.
    Organization(&'a OrganizationId),
    /// A project: its organization's row `FOR SHARE`, then the project row
    /// (`lock_access_projects`).
    Project(&'a ProjectId),
}

impl ManageCatalog {
    /// Locks `tenant` against every other change of it (and, for an
    /// organization, of its projects) until the transaction ends. A
    /// missing tenant takes no lock.
    pub async fn lock_tenant_for_change(
        conn: &mut PgConnection,
        tenant: ChangedTenant<'_>,
    ) -> Result<(), StoreError> {
        match tenant {
            ChangedTenant::Organization(organization) => {
                sqlx::query!(
                    "SELECT o.organization_id FROM public.organizations o
                     WHERE o.organization_id = $1
                     FOR NO KEY UPDATE OF o",
                    organization.as_str(),
                )
                .fetch_optional(conn)
                .await?;
            }
            ChangedTenant::Project(project) => {
                sqlx::query!(
                    "SELECT liberty_sql.lock_access_projects(ARRAY[owned.project_id], '{}')
                     FROM (SELECT p.project_id FROM public.projects p
                           JOIN public.organizations o ON o.organization_id = p.organization_id
                           WHERE p.project_id = $1
                           FOR SHARE OF o) owned",
                    project.as_str(),
                )
                .fetch_optional(conn)
                .await?;
            }
        }
        Ok(())
    }
}
