//! What a principal is granted ([`ScopeGrants`], the one input task MF2
//! fills from memberships) and how it becomes a
//! [`TenantScope`]: the visibility rules.
//!
//! **Visibility** (`unverified: fixture mgmt-visibility`; least privilege,
//! the owner may loosen it once the fixture is recorded):
//! - an instance administrator (or the local operator) sees everything;
//! - an organization administrator sees the organization and all its
//!   projects;
//! - a plain organization member sees the organization only, no project;
//! - a project member sees that project, and its organization's id and
//!   name only (no other project of it, no organization command).
//!
//! Two statements, one per shape of grant, so each keeps a plan that uses
//! the indexes (no `$1 OR …` branch for the planner to keep generic). Their
//! aliases (`org`, `proj`) differ from the scoped statements' on purpose:
//! they build the scope, so they cannot take one.

use liberty_core::{OrganizationId, ProjectId};
use sqlx::PgConnection;

use super::scope::{
    ManageCatalog, ScopeIssuer, ScopedOrganization, ScopedProject, TenantScope, Visibility,
};
use crate::catalog::decode;
use crate::error::StoreError;

/// A principal's standing in one organization: the only fact of an
/// organization role that visibility reads (plan Q17).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrganizationStanding {
    /// Administers the organization.
    Administrator,
    /// A plain member.
    Member,
}

/// One organization grant: the organization and the principal's standing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrganizationGrant {
    /// The organization.
    pub organization: OrganizationId,
    /// Administrator or member.
    pub standing: OrganizationStanding,
}

/// Everything one principal is granted, as scope resolution's one input
/// (what each grant holds stays in `liberty-manage`, keyed by these ids).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeGrants {
    /// An instance administrator or the local operator: sees everything.
    pub instance: bool,
    /// Its organization grants.
    pub organizations: Vec<OrganizationGrant>,
    /// The projects it is a member of.
    pub projects: Vec<ProjectId>,
}

impl ScopeGrants {
    /// The instance's grants: everything, no membership.
    pub fn instance() -> Self {
        Self {
            instance: true,
            ..Self::default()
        }
    }

    /// Why an organization the member statement returned is visible: the
    /// strongest of its organization grants, else through a project.
    fn visibility(&self, organization: &OrganizationId) -> Visibility {
        self.organizations
            .iter()
            .filter(|grant| &grant.organization == organization)
            .map(|grant| match grant.standing {
                OrganizationStanding::Administrator => Visibility::Administrator,
                OrganizationStanding::Member => Visibility::Member,
            })
            .max()
            .unwrap_or(Visibility::ThroughProject)
    }

    /// The granted organizations (only the administered ones when
    /// `administrators_only`), as bound.
    fn organization_ids(&self, administrators_only: bool) -> Vec<&str> {
        self.organizations
            .iter()
            .filter(|grant| {
                !administrators_only || grant.standing == OrganizationStanding::Administrator
            })
            .map(|grant| grant.organization.as_str())
            .collect()
    }
}

/// One row of a resolution statement: an organization (`organization` =
/// `id`) or a project.
struct ScopeRow {
    id: String,
    organization: String,
    is_organization: bool,
}

impl ManageCatalog {
    /// Just the caller's instance standing, without resolving any tenant IDs.
    /// Only for instance targets whose policy does not depend on tenant grants.
    pub fn instance_scope(_issuer: &ScopeIssuer, grants: &ScopeGrants) -> TenantScope {
        TenantScope {
            instance: grants.instance,
            organizations: Vec::new(),
            projects: Vec::new(),
        }
    }

    /// Resolves `grants` into the scope of one call, on `conn` (rows that
    /// exist now). Takes the store's [`ScopeIssuer`], so only the
    /// management service resolves scopes.
    pub async fn resolve_scope(
        issuer: &ScopeIssuer,
        conn: &mut PgConnection,
        grants: &ScopeGrants,
    ) -> Result<TenantScope, StoreError> {
        let rows = if grants.instance {
            sqlx::query_as!(
                ScopeRow,
                r#"SELECT org.organization_id AS "id!", org.organization_id AS "organization!",
                          true AS "is_organization!"
                   FROM organizations org
                   UNION ALL
                   SELECT proj.project_id, proj.organization_id, false FROM projects proj"#,
            )
            .fetch_all(&mut *conn)
            .await?
        } else {
            sqlx::query_as!(
                ScopeRow,
                r#"SELECT org.organization_id AS "id!", org.organization_id AS "organization!",
                          true AS "is_organization!"
                   FROM organizations org
                   WHERE org.organization_id = ANY($1)
                      OR org.organization_id IN
                         (SELECT proj.organization_id FROM projects proj
                          WHERE proj.project_id = ANY($3))
                   UNION ALL
                   SELECT proj.project_id, proj.organization_id, false FROM projects proj
                   WHERE proj.organization_id = ANY($2) OR proj.project_id = ANY($3)"#,
                &grants.organization_ids(false) as &[&str],
                &grants.organization_ids(true) as &[&str],
                &grants
                    .projects
                    .iter()
                    .map(AsRef::as_ref)
                    .collect::<Vec<&str>>() as &[&str],
            )
            .fetch_all(&mut *conn)
            .await?
        };
        scope_of(issuer, grants, rows)
    }
}

/// The scope `rows` describe, sorted byte-wise for the binary searches (the
/// database's collation may order ids differently).
fn scope_of(
    issuer: &ScopeIssuer,
    grants: &ScopeGrants,
    rows: Vec<ScopeRow>,
) -> Result<TenantScope, StoreError> {
    let mut scope = ManageCatalog::instance_scope(issuer, grants);
    for row in rows {
        if row.is_organization {
            let id: OrganizationId = decode("organizations.organization_id", row.id)?;
            let visibility = if grants.instance {
                Visibility::Instance
            } else {
                grants.visibility(&id)
            };
            scope
                .organizations
                .push(ScopedOrganization { id, visibility });
        } else {
            scope.projects.push(ScopedProject {
                id: decode("projects.project_id", row.id)?,
                organization: decode("projects.organization_id", row.organization)?,
            });
        }
    }
    scope
        .organizations
        .sort_unstable_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    scope
        .projects
        .sort_unstable_by(|a, b| a.id.as_ref().cmp(b.id.as_ref()));
    Ok(scope)
}
