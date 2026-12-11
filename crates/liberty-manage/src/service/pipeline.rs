//! [`Service`]: the one pipeline every management call runs, in this
//! order: exposure and rate limit → scope (the caller's `TenantScope`,
//! resolved by the store on the call's transaction, and the target in it)
//! → authorize (the catalog row's requirement against what the caller
//! holds there; a change of an organization or a project locks it first
//! and reads the caller there: `standing`) → validate (input, then confirmation, against the row as
//! the transaction reads it: `confirm.rs`) → dry-run plan, or apply and
//! audit in that one transaction. A refusal after the scope is
//! audited and committed in the same transaction (which changed nothing);
//! a dry run drops it.

use std::sync::Arc;
use std::time::Instant;

use liberty_core::{ContentMcpPolicy, ManagementLimits, ProjectId};
use liberty_store::{ManageCatalog, ScopeGrants, ScopeIssuer};

use crate::audit::{self, AuditEvent, AuditOutcome};
use crate::catalog::{CatalogEntry, Effect, FrontEnd, Requirement, TargetLevel};
use crate::command::instance::{MetricsHistoryReader, MetricsReader};
use crate::error::{Error, Missing, Result};
use crate::limit::{Caller, Limiter};
use crate::policy::Memberships;
use crate::secrets::KeyProvider;
use crate::service::confirm::{Confirm, confirmation};
use crate::service::context::{CallContext, Channel, Mode, Outcome};
use crate::service::handler::{Call, Handler};
use crate::service::port::{MembershipSource, Ports};
use crate::service::standing::admit_in;
use crate::webhook::HostResolver;

/// The management service: front ends hand it typed commands
/// ([`run`](Self::run)) or catalog names ([`run_named`](Self::run_named)).
pub struct Service {
    catalog: ManageCatalog,
    /// The store's one capability to resolve scopes and write audit rows;
    /// only this service holds it.
    issuer: ScopeIssuer,
    members: Arc<dyn MembershipSource>,
    limiter: Limiter,
    ports: Ports,
    pub(super) mailer: Option<Arc<dyn crate::invites::InvitationMailer>>,
    pub(super) content: Option<super::dispatch::ProjectReads>,
    pub(super) groq_explainer: Option<super::dispatch::GroqExplainerBinding>,
}

impl Service {
    /// Bind the command pipeline once to this store and its sole scope
    /// issuer. Returns `None` if another service already claimed it.
    pub fn for_store(store: &liberty_store::Store, limits: ManagementLimits) -> Option<Self> {
        let catalog = store.manage().clone();
        let issuer = catalog.scope_issuer()?;
        let members = Arc::new(crate::StoreMembershipSource::new(store.clone()));
        Some(Self::new(catalog, issuer, members, limits))
    }

    /// A service over the store's management `catalog`, holding its
    /// `issuer`, reading memberships from `members`, rate-limited by
    /// `limits`.
    pub fn new(
        catalog: ManageCatalog,
        issuer: ScopeIssuer,
        members: Arc<dyn MembershipSource>,
        limits: ManagementLimits,
    ) -> Self {
        Self {
            catalog,
            issuer,
            members,
            content: None,
            mailer: None,
            groq_explainer: None,
            limiter: Limiter::new(limits, Instant::now()),
            ports: Ports::default(),
        }
    }

    /// Seals and opens webhook secrets and headers with `keys` (without
    /// one, a hook with either is refused: `Error::KeysUnavailable`).
    #[must_use]
    pub fn with_keys(mut self, keys: Arc<dyn KeyProvider>) -> Self {
        self.ports.keys = Some(keys);
        self
    }

    /// The store's management catalog, its scope issuer and the ports: for
    /// the batches the service runs as the instance, not as a caller
    /// (`command::instance`'s `job`).
    pub(crate) const fn job_parts(&self) -> (&ManageCatalog, &ScopeIssuer, &Ports) {
        (&self.catalog, &self.issuer, &self.ports)
    }

    /// The store's management catalog.
    pub(super) const fn catalog(&self) -> &ManageCatalog {
        &self.catalog
    }

    /// The store's sole scope and audit issuer.
    pub(super) const fn issuer(&self) -> &ScopeIssuer {
        &self.issuer
    }

    /// Where the caller's memberships come from.
    pub(super) fn members(&self) -> &dyn MembershipSource {
        &*self.members
    }

    /// Resolves webhook hosts with `resolver` instead of the system's.
    #[must_use]
    pub fn with_resolver(mut self, resolver: Arc<dyn HostResolver>) -> Self {
        self.ports.resolver = resolver;
        self
    }

    /// Reads in-process host, pool, real-time, and cache telemetry on demand
    /// for `instance.metrics`.
    #[must_use]
    pub fn with_metrics(mut self, metrics: Arc<dyn MetricsReader>) -> Self {
        self.ports.metrics = Some(metrics);
        self
    }

    /// Send Console invitations through this relay after a successful commit.
    #[must_use]
    pub fn with_invitation_mailer(
        mut self,
        mailer: Arc<dyn crate::invites::InvitationMailer>,
    ) -> Self {
        self.mailer = Some(mailer);
        self
    }

    /// Provide a local cache for Console history lookups.
    #[must_use]
    pub fn with_metrics_history(mut self, reader: Arc<dyn MetricsHistoryReader>) -> Self {
        self.ports.metrics_history = Some(reader);
        self
    }

    /// Runs `cmd`. A destructive apply on a generated front end runs
    /// only when `confirm` confirms the row it deletes; HTTP needs none.
    pub async fn run<C: Handler>(
        &self,
        ctx: &CallContext,
        cmd: C,
        mode: Mode,
        confirm: Option<&Confirm>,
    ) -> Result<Outcome<C::Output>> {
        self.admit(ctx, &C::ENTRY)?;
        self.proceed(ctx, cmd, mode, confirm).await
    }

    /// Refuses a command its front end does not offer, then counts the call
    /// against the caller's quotas.
    pub(crate) fn admit(&self, ctx: &CallContext, entry: &CatalogEntry) -> Result<()> {
        let channel = ctx.channel();
        let offered = match channel {
            Channel::Http => entry.served_over_http(),
            Channel::Generated(FrontEnd::Console) => {
                entry.is_console_read() || entry.is_console_write()
            }
            Channel::Generated(FrontEnd::Mcp)
                if entry.exposure().offers(FrontEnd::ProjectContent) =>
            {
                self.content.is_some()
            }
            Channel::Generated(FrontEnd::Mcp)
                if entry.exposure().offers(FrontEnd::LinkedDiscovery) =>
            {
                self.content.is_none()
                    && ctx
                        .mcp_caller()
                        .is_some_and(crate::Authenticated::linked_user)
            }
            Channel::Generated(front_end) => entry.exposure().offers(front_end),
        };
        // On a content-bound MCP service, only `ProjectContent` commands
        // (subject to `check_content_policy`) and selected-project discovery
        // reads (`project.get`, `dataset.list`, `schema.list`, `schema.get`)
        // are admitted — blocking both admin writes and admin reads such as
        // `token.list`, `member.list`, `hook.list`, and `invite.list`.
        let blocked_on_content = self.content.is_some()
            && !entry.exposure().offers(FrontEnd::ProjectContent)
            && !entry.is_project_discovery_read();
        if !offered || blocked_on_content {
            return Err(Error::NotOffered {
                command: entry.name(),
                channel,
            });
        }
        let principal = ctx.principal().map(Caller::Principal);
        let callers = principal.into_iter().chain([Caller::Client(ctx.client())]);
        self.limiter
            .admit(callers, entry.effect(), Instant::now())
            .map_err(|retry_after| Error::RateLimited { retry_after })
    }

    /// The one Content MCP policy check, right beside [`admit`](Self::admit).
    /// Applies to MCP agents only (stdio and remote); computes the effective
    /// ceiling `min(project_current_level, grant_consented_level)` so lowering
    /// a project's policy takes effect on the very next call while raising it
    /// never widens an existing remote OAuth grant without new consent.
    pub(crate) async fn check_content_policy(
        &self,
        ctx: &CallContext,
        project: &ProjectId,
        required: ContentMcpPolicy,
    ) -> Result<ContentMcpPolicy> {
        if ctx.channel() != Channel::Generated(FrontEnd::Mcp) {
            return Ok(ContentMcpPolicy::Publish);
        }
        let Some(binding) = self.content.as_ref() else {
            return Err(Error::Forbidden {
                missing: Requirement::ContentWrite(required),
            });
        };
        let project_level = binding
            .store
            .catalog()
            .project_content_mcp_policy(project)
            .await?
            .ok_or(Error::NotFound(Missing::Target(TargetLevel::Project)))?;
        let effective = match ctx.consented_content_policy() {
            Some(consented) => project_level.min(consented),
            None => project_level,
        };
        if !effective.allows(required) {
            return Err(Error::ContentPolicyDenied {
                required,
                effective,
            });
        }
        Ok(effective)
    }

    /// Everything after [`admit`](Self::admit).
    pub(crate) async fn proceed<C: Handler>(
        &self,
        ctx: &CallContext,
        cmd: C,
        mode: Mode,
        confirm: Option<&Confirm>,
    ) -> Result<Outcome<C::Output>> {
        let entry = C::ENTRY;
        let target = cmd.target();
        self.check_selection(ctx, &target)?;
        let subject = cmd.subject();
        let (memberships, mut tx) = self.begin(ctx, &entry, &target).await?;
        let grants = memberships
            .as_ref()
            .map_or_else(ScopeGrants::instance, Memberships::scope_grants);
        let scope = self
            .resolve_scope(&target, entry.requires(), &grants, &mut tx)
            .await?;
        let (admitted, held) = match admit_in(&entry, &target, memberships.as_ref(), &scope) {
            Ok(admitted) => admitted,
            Err((refused, place)) => {
                let event = AuditEvent::new(
                    ctx,
                    entry.name(),
                    place.as_ref(),
                    subject,
                    AuditOutcome::Denied,
                    None,
                );
                audit::record(&self.issuer, tx.conn(), &event).await?;
                tx.commit().await?;
                return Err(refused);
            }
        };
        cmd.validate()?;
        let member = ctx.principal().zip(memberships.as_ref());
        let ports = (&self.ports, &*self.members);
        let call = Call::new((member, ctx.actor().1), ctx, held, &scope, ports);
        confirmation(ctx, mode, (&cmd, &call), &mut tx, confirm).await?;
        let audit = |change| {
            AuditEvent::new(
                ctx,
                entry.name(),
                Some(&admitted),
                subject,
                AuditOutcome::Applied,
                Some(change),
            )
        };
        if mode == Mode::DryRun && entry.effect() != Effect::Read {
            let planned = cmd.preview(&call, &mut tx).await?;
            return Ok(Outcome::WouldApply(Box::new(audit(planned))));
        }
        let applied = cmd.apply(&call, &mut tx).await?;
        if entry.effect() != Effect::Read {
            audit::record(&self.issuer, tx.conn(), &audit(applied.change)).await?;
        }
        tx.commit().await?;
        Ok(Outcome::Applied(applied.output))
    }
}
