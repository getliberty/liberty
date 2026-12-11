//! Who calls and what it holds: the pipeline's scope and authorize stages'
//! inputs. A change of an organization or a project locks that tenant
//! before it reads the caller's memberships, on the call's transaction
//! (`ManageCatalog::lock_tenant_for_change`; decision
//! `2026-12-18-authorization-fixes`), so a change to the caller that
//! commits while the call waits is the one every guard sees: the
//! requirement, the role ceiling and the last administrator alike.
//! Management changes in one tenant run one at a time. Every other call
//! reads the memberships before its transaction begins.
//! Human review: auth, transactions (the lock comes first, then the
//! memberships, then the command's own locks).

use liberty_auth::PermissionSet as DocumentPermissions;
use liberty_store::{ChangedTenant, ManageCatalog, ScopeGrants, TenantScope};

use crate::audit::{self, AuditEvent, AuditOutcome, Subject};
use crate::catalog::{CatalogEntry, Effect, FrontEnd, Requirement};
use crate::error::{Error, Missing, Result};
use crate::policy::{Memberships, PermissionSet, RoleCeiling, Standing, authorize};
use crate::service::context::CallContext;
use crate::service::pipeline::Service;
use crate::service::port::ManageTx;
use crate::tenancy::{Admitted, Target};

impl Service {
    /// The caller's memberships and the call's transaction: for a change
    /// of an organization or a project, read on the transaction after the
    /// tenant lock; otherwise before it begins.
    pub(super) async fn begin(
        &self,
        ctx: &CallContext,
        entry: &CatalogEntry,
        target: &Target,
    ) -> Result<(Option<Memberships>, ManageTx)> {
        let locked = entry.effect() != Effect::Read
            && matches!(
                target,
                Target::Organization(_) | Target::Project(_) | Target::Dataset(_)
            );
        if !locked {
            let memberships = self.resolve_memberships(ctx, entry).await?;
            return Ok((memberships, ManageTx::begin(self.catalog()).await?));
        }
        let mut tx = ManageTx::begin(self.catalog()).await?;
        let tenant = match target {
            Target::Organization(id) => Some(ChangedTenant::Organization(id)),
            Target::Project(id) => Some(ChangedTenant::Project(id)),
            Target::Dataset(scope) => Some(ChangedTenant::Project(&scope.project)),
            Target::Instance => None,
        };
        if let Some(tenant) = tenant {
            ManageCatalog::lock_tenant_for_change(tx.conn(), tenant).await?;
        }
        let memberships = match ctx.principal() {
            None => None,
            Some(_) if ctx.is_synthetic_dev() => admitted_with(ctx, entry)?,
            Some(principal) => {
                let now = self.members().effective_on(principal, &mut tx).await?;
                // A caller admitted with fewer roles (one project's, from a
                // data-plane identity) is never widened by the re-read.
                Some(match admitted_with(ctx, entry)? {
                    Some(bound) => now.within(&bound),
                    None => now,
                })
            }
        };
        Ok((memberships, tx))
    }

    async fn resolve_memberships(
        &self,
        ctx: &CallContext,
        entry: &CatalogEntry,
    ) -> Result<Option<Memberships>> {
        if let Some(admitted) = admitted_with(ctx, entry)? {
            return Ok(Some(admitted));
        }
        match ctx.principal() {
            None => Ok(None),
            Some(principal) => Ok(Some(self.members().effective(principal).await?)),
        }
    }

    pub(super) async fn resolve_scope(
        &self,
        target: &Target,
        requires: Requirement,
        grants: &ScopeGrants,
        tx: &mut ManageTx,
    ) -> Result<TenantScope> {
        // An instance target alone does not suffice. Discovery commands still
        // need the directory to filter results by the caller's tenant grants.
        match (target, requires) {
            (Target::Instance, Requirement::InstanceAdmin(_) | Requirement::LocalOperator) => {
                Ok(ManageCatalog::instance_scope(self.issuer(), grants))
            }
            _ => Ok(ManageCatalog::resolve_scope(self.issuer(), tx.conn(), grants).await?),
        }
    }

    /// Runs selection, scope resolution, and requirement authorization on a
    /// short management transaction, recording any denial and releasing the
    /// transaction before returning so downstream data-plane reads never hold
    /// a management connection.
    pub(super) async fn authorize_read(
        &self,
        ctx: &CallContext,
        entry: &CatalogEntry,
        target: &Target,
        subject: Subject,
    ) -> Result<()> {
        self.check_selection(ctx, target)?;
        let (memberships, mut tx) = self.begin(ctx, entry, target).await?;
        let grants = memberships
            .as_ref()
            .map_or_else(ScopeGrants::instance, Memberships::scope_grants);
        let scope = self
            .resolve_scope(target, entry.requires(), &grants, &mut tx)
            .await?;
        if let Err((refused, place)) = admit_in(entry, target, memberships.as_ref(), &scope) {
            let event = AuditEvent::new(
                ctx,
                entry.name(),
                place.as_ref(),
                subject,
                AuditOutcome::Denied,
                None,
            );
            audit::record(self.issuer(), tx.conn(), &event).await?;
            tx.commit().await?;
            return Err(refused);
        }
        tx.commit().await?;
        Ok(())
    }
}

/// The memberships the caller arrived with, resolved with its identity
/// (`None`: none; the store gives them).
fn admitted_with(ctx: &CallContext, entry: &CatalogEntry) -> Result<Option<Memberships>> {
    if entry.exposure().offers(FrontEnd::LinkedDiscovery) {
        // The linked user and these memberships were resolved together for
        // this request. Narrow before resolving the scope, even for admins.
        let linked = ctx.resolved_memberships().ok_or(Error::Forbidden {
            missing: entry.requires(),
        })?;
        return Ok(Some(Memberships {
            projects: linked.projects.clone(),
            ..Memberships::default()
        }));
    }
    Ok(ctx.resolved_memberships().cloned())
}

/// The scope and authorize stages, pure: `target` in `scope`, and what the
/// caller holds there against the row's requirement (the local operator,
/// without memberships, holds everything). `Err` carries the refusal and
/// where the target sits, if the caller may know.
pub(super) fn admit_in<'s>(
    entry: &CatalogEntry,
    target: &Target,
    memberships: Option<&Memberships>,
    scope: &'s TenantScope,
) -> std::result::Result<(Admitted<'s>, RoleCeiling), (Error, Option<Admitted<'s>>)> {
    let admitted = target
        .resolve_in(scope)
        .map_err(|missing| (Error::NotFound(Missing::Target(missing.level)), None))?;
    let (standing, holding) = match memberships {
        None => (Standing::Operator, RoleCeiling::OPERATOR),
        Some(memberships) => {
            let held: PermissionSet = memberships.held_at(&admitted);
            let project = admitted.project.map(|p| &p.id);
            let documents: DocumentPermissions = memberships.documents_at(project);
            (
                Standing::Member {
                    instance_admin: admitted.instance,
                    project,
                    memberships,
                    held,
                },
                RoleCeiling::of(held, documents),
            )
        }
    };
    match authorize(entry.requires(), standing) {
        Ok(()) => Ok((admitted, holding)),
        Err(refused) => Err((refused, Some(admitted))),
    }
}
