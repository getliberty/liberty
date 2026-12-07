//! The tenant scope every management statement takes, the catalog handle
//! that opens their transaction, and the capability that resolves scopes.
//!
//! **The scoped-query pattern.** Every statement in `manage/` binds the
//! scope's ids as `$1` and keeps only rows whose tenant is in it:
//! `p.project_id = ANY($1)` or `o.organization_id = ANY($1)`, in its
//! `WHERE` or in the `SELECT` an `INSERT` reads from. A row outside the
//! scope is never read, changed or created, and the statement answers the
//! same typed `NotFound` as for a missing row (no existence oracle across
//! tenants). The unit test `every_statement_filters_on_the_scope` checks
//! each file of this module and names the few unscoped statements.
//!
//! **One transaction.** Every statement runs on the `&mut PgConnection` it
//! is given ([`ManageCatalog::begin`]'s transaction), so a command's change
//! and its audit row commit or roll back together.
//!
//! **Lock order.** A statement that changes a project's children locks the
//! project row first (`cors_origins`: add and delete both update
//! `projects.cors_generation` before touching the origin), so two calls on
//! one project queue instead of deadlocking.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use liberty_core::{OrganizationId, ProjectId};
use sqlx::{Postgres, Transaction};

use crate::catalog::ProjectRow;
use crate::error::StoreError;
use crate::pool::TrackedPool;

/// The tenant-scoped management catalog
/// ([`Store::manage`](crate::Store::manage)): its statements are associated
/// functions that take the connection (a transaction from
/// [`begin`](Self::begin)) and a [`TenantScope`]; there is no unscoped
/// variant. Holds no cached state.
#[derive(Debug, Clone)]
pub struct ManageCatalog {
    tracked: TrackedPool,
    /// Whether [`scope_issuer`](Self::scope_issuer) has minted its one
    /// issuer (shared by every clone of the store).
    issued: Arc<AtomicBool>,
}

/// The capability to resolve tenant scopes and write audit rows: minted
/// once per store ([`ManageCatalog::scope_issuer`]), not `Clone`, and
/// named only in `liberty-store`, `liberty-manage` and `liberty-server`
/// (tidy rule `capability`).
#[derive(Debug)]
pub struct ScopeIssuer {
    _minted: (),
}

impl ManageCatalog {
    pub(crate) fn new(tracked: TrackedPool) -> Self {
        Self {
            tracked,
            issued: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn with_tracked_pool(&self, tracked: TrackedPool) -> Self {
        Self {
            tracked,
            issued: Arc::clone(&self.issued),
        }
    }

    /// Opens the transaction of one management call; dropping it without
    /// `commit` rolls it back.
    pub async fn begin(&self) -> Result<Transaction<'static, Postgres>, StoreError> {
        Ok(self.tracked.begin_owned().await?)
    }

    /// The store's one [`ScopeIssuer`], for the management service; `None`
    /// once it has been taken.
    pub fn scope_issuer(&self) -> Option<ScopeIssuer> {
        let taken = self.issued.swap(true, Ordering::AcqRel);
        (!taken).then_some(ScopeIssuer { _minted: () })
    }
}

/// Why a scope holds an organization (`unverified: fixture
/// mgmt-visibility`; least privilege until the fixture is recorded).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Visibility {
    /// Through a project of it: its id and name only
    /// ([`ManageCatalog::organization_name`]), no other project, and not a
    /// target of organization commands.
    ThroughProject,
    /// A plain member: the organization, none of its projects.
    Member,
    /// An administrator: the organization and every project of it.
    Administrator,
    /// An instance administrator or the local operator: everything.
    Instance,
}

/// An organization the scope holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedOrganization {
    /// The organization.
    pub id: OrganizationId,
    /// Why the scope holds it.
    pub visibility: Visibility,
}

impl ScopedOrganization {
    /// Whether this organization can be targeted directly, subject to grants.
    pub fn is_target(&self) -> bool {
        self.visibility >= Visibility::Member
    }
}

/// Seek by bytewise id and filter before counting page slots. O(log n +
/// scanned ids) time for a constant-time predicate, O(limit) auxiliary space.
pub(super) fn page_ids<'a, T>(
    rows: &'a [T],
    after: Option<&str>,
    limit: std::num::NonZeroU8,
    id: impl Fn(&T) -> &str,
    allows: impl Fn(&T) -> bool,
) -> Vec<&'a str> {
    let start = after.map_or(0, |after| rows.partition_point(|row| id(row) <= after));
    rows[start..]
        .iter()
        .filter(|row| allows(row))
        .take(usize::from(limit.get()))
        .map(id)
        .collect()
}

/// A project the scope holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedProject {
    /// The project.
    pub id: ProjectId,
    /// The organization that owns it (always in the scope too).
    pub organization: OrganizationId,
}

/// The organizations and projects one principal may see, resolved once per
/// call ([`ManageCatalog::resolve_scope`]). For instance-only commands,
/// [`ManageCatalog::instance_scope`] omits both tenant lists. The scope
/// carries ids and [`Visibility`] only; `liberty-manage` attaches what the
/// principal holds by id. It has no public constructor, so no caller can
/// name ids it did not resolve.
///
/// ```compile_fail
/// // scope_cannot_be_built_outside_manage: no literal, no `new`, no `Default`.
/// let scope = liberty_store::TenantScope {
///     instance: false, organizations: Vec::new(), projects: Vec::new(),
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantScope {
    pub(crate) instance: bool,
    /// Sorted by id, byte-wise.
    pub(crate) organizations: Vec<ScopedOrganization>,
    /// Sorted by id, byte-wise.
    pub(crate) projects: Vec<ScopedProject>,
}

impl TenantScope {
    /// The scope of `project` alone, which
    /// [`ManageCatalog::create_project`] made in the current transaction in
    /// an organization of the creating call's scope: that scope was
    /// resolved before the project existed, so it cannot name it.
    pub(super) fn of_created(project: &ProjectRow) -> Self {
        Self {
            instance: false,
            organizations: Vec::new(),
            projects: vec![ScopedProject {
                id: project.id.clone(),
                organization: project.organization.clone(),
            }],
        }
    }

    /// Whether the principal is an instance administrator or the local operator.
    pub fn is_instance(&self) -> bool {
        self.instance
    }

    /// Every organization the scope holds, by id.
    pub fn organizations(&self) -> &[ScopedOrganization] {
        &self.organizations
    }

    /// Every project the scope holds, by id.
    pub fn projects(&self) -> &[ScopedProject] {
        &self.projects
    }

    /// The organization, when the scope holds it (O(log n)).
    pub fn organization(&self, id: &OrganizationId) -> Option<&ScopedOrganization> {
        let at = self
            .organizations
            .binary_search_by(|o| o.id.as_str().cmp(id.as_str()))
            .ok()?;
        self.organizations.get(at)
    }

    /// The project, when the scope holds it (O(log n)).
    pub fn project(&self, id: &ProjectId) -> Option<&ScopedProject> {
        let at = self
            .projects
            .binary_search_by(|p| p.id.as_ref().cmp(id.as_ref()))
            .ok()?;
        self.projects.get(at)
    }

    /// Whether the scope holds `organization` (at any visibility).
    pub fn holds_organization(&self, organization: &OrganizationId) -> bool {
        self.organization(organization).is_some()
    }

    /// Whether the scope holds `project`.
    pub fn holds_project(&self, project: &ProjectId) -> bool {
        self.project(project).is_some()
    }

    /// `$1` of an organization statement: organizations seen as a member
    /// or more (not those seen only through a project).
    pub(crate) fn member_organization_ids(&self) -> Vec<&str> {
        self.organizations
            .iter()
            .filter(|o| o.is_target())
            .map(|o| o.id.as_str())
            .collect()
    }

    /// `$1` of the id-and-name lookup: every organization of the scope.
    pub(crate) fn visible_organization_ids(&self) -> Vec<&str> {
        self.organizations.iter().map(|o| o.id.as_str()).collect()
    }

    /// `$1` of a project, dataset or project-child statement.
    pub(crate) fn project_ids(&self) -> Vec<&str> {
        self.projects.iter().map(|p| p.id.as_ref()).collect()
    }

    /// Checks `project` is in `self` and builds the four common bind arguments
    /// (`projects`, `project`, `after`, `limit`) of a keyset-paged project child
    /// query.
    pub(super) fn project_page<'a>(
        &'a self,
        project: &'a ProjectId,
        after: Option<&'a str>,
        limit: std::num::NonZeroU8,
    ) -> Result<ProjectPage<'a>, StoreError> {
        self.project(project).ok_or(StoreError::ProjectNotFound)?;
        Ok(ProjectPage {
            projects: self.project_ids(),
            project: project.as_str(),
            after,
            limit: i64::from(limit.get()),
        })
    }
}

/// Bind arguments for a keyset-paged query over a project's children
/// (`WHERE p.project_id = ANY($1) AND p.project_id = $2 AND id > COALESCE($3, '') LIMIT $4`).
pub(super) struct ProjectPage<'a> {
    pub(super) projects: Vec<&'a str>,
    pub(super) project: &'a str,
    pub(super) after: Option<&'a str>,
    pub(super) limit: i64,
}

/// The value of an outer-joined `column`: a list joins its children to the
/// project row, so "no project" (no row) and "no children" (one row of
/// NULLs, skipped by the caller) differ; any other NULL breaks the schema.
pub(crate) fn joined<T>(column: &'static str, value: Option<T>) -> Result<T, StoreError> {
    value.ok_or_else(|| StoreError::InvalidStoredValue {
        column,
        value: String::new(),
        reason: "NULL in a NOT NULL column".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    /// Each file of `manage/` with statements, its source, and its
    /// statements that are unscoped on purpose (why, one per statement).
    const FILES: &[(&str, &str, &[&str])] = &[
        ("organizations.rs", include_str!("organizations.rs"), &[]),
        (
            "organizations/members.rs",
            include_str!("organizations/members.rs"),
            &[],
        ),
        (
            "organizations/writes.rs",
            include_str!("organizations/writes.rs"),
            &[
                "the instance creates a new organization: no existing tenant id to filter by; `scope.is_instance()` checked",
            ],
        ),
        ("projects.rs", include_str!("projects.rs"), &[]),
        (
            "projects/writes.rs",
            include_str!("projects/writes.rs"),
            &[],
        ),
        (
            "projects/members.rs",
            include_str!("projects/members.rs"),
            &[],
        ),
        (
            "projects/invitations.rs",
            include_str!("projects/invitations.rs"),
            &["the accept: the code is the authority; the invitee has no scope in the project yet"],
        ),
        (
            "datasets/writes.rs",
            include_str!("datasets/writes.rs"),
            &[],
        ),
        ("datasets/row.rs", include_str!("datasets/row.rs"), &[]),
        ("datasets/fork.rs", include_str!("datasets/fork.rs"), &[]),
        (
            "datasets/fork/assets.rs",
            include_str!("datasets/fork/assets.rs"),
            &[],
        ),
        (
            "datasets/fork/batch.rs",
            include_str!("datasets/fork/batch.rs"),
            &[],
        ),
        (
            "datasets/fork/head.rs",
            include_str!("datasets/fork/head.rs"),
            &[],
        ),
        (
            "datasets/fork/time_travel.rs",
            include_str!("datasets/fork/time_travel.rs"),
            &[],
        ),
        (
            "datasets/listing.rs",
            include_str!("datasets/listing.rs"),
            &[],
        ),
        (
            "datasets/mirror.rs",
            include_str!("datasets/mirror.rs"),
            &[],
        ),
        (
            "datasets/schemas.rs",
            include_str!("datasets/schemas.rs"),
            &[],
        ),
        ("cors.rs", include_str!("cors.rs"), &[]),
        ("robots.rs", include_str!("robots.rs"), &[]),
        ("graphql_apis.rs", include_str!("graphql_apis.rs"), &[]),
        (
            "graphql_apis/writes.rs",
            include_str!("graphql_apis/writes.rs"),
            &[],
        ),
        (
            "grants.rs",
            include_str!("grants.rs"),
            &["the instance resolution: it builds the scope, so it cannot take one"],
        ),
        (
            "audit.rs",
            include_str!("audit.rs"),
            &["the audit append: the log records denials of foreign targets too"],
        ),
    ];

    /// The tenant columns a scoped statement filters on.
    const TENANT_COLUMNS: [&str; 2] = ["project_id", "organization_id"];

    /// Whether `sql` keeps only rows of the scope:
    /// `<alias>.<tenant column> = ANY($1)`.
    fn filters_on_the_scope(sql: &str) -> bool {
        sql.match_indices(" = ANY($1)").any(|(at, _)| {
            let operand = sql[..at].rsplit([' ', '\n', '(']).next().unwrap_or("");
            operand.split_once('.').is_some_and(|(alias, column)| {
                !alias.is_empty()
                    && alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && TENANT_COLUMNS.contains(&column)
            })
        })
    }

    /// The SQL literal that opens `call` (`"…"` or `r#"…"#`).
    fn sql_of(call: &str) -> &str {
        let plain = call.find('"').unwrap_or(call.len());
        match call.find("r#\"") {
            Some(raw) if raw < plain => {
                let body = &call[raw + 3..];
                &body[..body.find("\"#").unwrap_or(body.len())]
            }
            _ => {
                let body = &call[plain + 1..];
                &body[..body.find('"').unwrap_or(body.len())]
            }
        }
    }

    #[test]
    fn the_scope_filter_names_a_tenant_column() {
        assert!(filters_on_the_scope("WHERE p.project_id = ANY($1) AND x"));
        assert!(filters_on_the_scope("WHERE (g.organization_id = ANY($1))"));
        assert!(!filters_on_the_scope("WHERE p.name = ANY($1)"));
        assert!(!filters_on_the_scope("WHERE project_id = ANY($1)"));
        assert!(!filters_on_the_scope("WHERE p.project_id = ANY($2)"));
    }

    #[test]
    fn every_statement_filters_on_the_scope() {
        for &(file, source, unscoped) in FILES {
            // Product code only: a test module may run any statement.
            let product = source
                .split_once("\n#[cfg(test)]")
                .map_or(source, |(code, _)| code);
            let statements: Vec<&str> = product.split("sqlx::query").skip(1).map(sql_of).collect();
            assert!(!statements.is_empty(), "{file} has no statement");
            let open: Vec<&str> = statements
                .into_iter()
                .filter(|sql| !filters_on_the_scope(sql))
                .collect();
            assert_eq!(
                open.len(),
                unscoped.len(),
                "{file}: statements without `<alias>.<tenant column> = ANY($1)` \
                 (allowed: {unscoped:?}): {open:#?}"
            );
        }
    }
}
