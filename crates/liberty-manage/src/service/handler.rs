//! [`Handler`]: what a command does once the pipeline has admitted it, and
//! the [`Call`] it is given. Its catalog row says who may run it; the
//! handler never re-declares that.

use futures_util::future::{BoxFuture, ready};
use liberty_store::{AuditActorKind, StoreError, TenantScope};

use crate::audit::{Change, Subject};
use crate::catalog::{Command, TargetLevel};
use crate::command::instance::{MetricsHistoryReader, MetricsReader};
use crate::error::{Error, Missing, Result, ValidationError};
use crate::policy::{Memberships, PermissionSet, RoleCeiling};
use crate::principal::Principal;
use crate::secrets::KeyProvider;
use crate::service::confirm::RowIdentity;
use crate::service::port::{ManageTx, MembershipSource, Ports};
use crate::tenancy::Admitted;
use crate::webhook::HostResolver;

/// Pure input validation beyond serde deserialization.
///
/// Every [`Handler`] must implement this explicitly — there is no accepting
/// default. Commands with raw or cross-field constraints check them here;
/// commands whose deserialized field types enforce every constraint register
/// once in `catalog/typed_inputs.rs`.
pub trait Validate {
    /// Checks the input beyond its schema. Pure.
    fn validate(&self) -> std::result::Result<(), ValidationError>;
}

/// A command's behaviour. The command's task implements it; until then
/// `commands!` (`catalog/table.rs`) generates one that answers
/// `Error::NotImplemented`.
pub trait Handler: Command + Validate {
    /// What the command acts on: the audit row's target, and the id a
    /// destructive command is confirmed with (`cors.delete`: the origin id;
    /// `dataset.delete`: the dataset name).
    fn subject(&self) -> Subject;

    /// The change a dry run reports, from the input alone.
    fn plan(&self) -> Result<Change>;

    /// The change a dry run reports, read on `tx` (which the dry run rolls
    /// back) when it depends on what the store holds: `audit.prune` counts
    /// the rows it would delete. The default is [`plan`](Self::plan).
    fn preview<'a>(
        &'a self,
        _call: &'a Call<'a>,
        _tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Change>> {
        Box::pin(ready(self.plan()))
    }

    /// The identity of the row a destructive command deletes, read on
    /// `tx` under a row lock (`FOR UPDATE`), so it cannot change before
    /// [`apply`](Self::apply) runs in the same transaction;
    /// `Error::NotFound` when there is no such row. A person's
    /// confirmation is bound to it. Only destructive commands are asked;
    /// the default, for every other command and a destructive one that
    /// cannot tell yet, is `Error::NotImplemented`, so nothing is deleted
    /// unbound.
    fn identity<'a>(
        &'a self,
        _call: &'a Call<'a>,
        _tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<RowIdentity>> {
        Box::pin(ready(Err(Error::NotImplemented {
            command: Self::ENTRY.name(),
        })))
    }

    /// Makes the change with `tx`'s connection, scoped to `call`'s scope
    /// (a list filters the scoped rows by its catalog grant).
    /// The pipeline writes the audit row in the same
    /// transaction and commits; an error rolls everything back.
    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Self::Output>>>;
}

/// The admitted call a handler runs as: who, what it holds at the target,
/// and its tenant scope. Only the pipeline builds one.
#[derive(Clone, Copy)]
pub struct Call<'a> {
    /// The user or robot and its memberships; `None` for the local
    /// operator.
    member: Option<(&'a Principal, &'a Memberships)>,
    /// Derived from the authenticated caller, never the command input.
    pub(crate) context: &'a super::CallContext,
    /// Trusted actor id as recorded in the management audit log.
    pub(crate) actor_id: &'a str,
    /// What the caller holds at the target, as the role ceiling compares it.
    holding: RoleCeiling,
    scope: &'a TenantScope,
    ports: &'a Ports,
    members: &'a dyn MembershipSource,
}

impl<'a> Call<'a> {
    pub(crate) const fn new(
        (member, actor_id): (Option<(&'a Principal, &'a Memberships)>, &'a str),
        context: &'a super::CallContext,
        holding: RoleCeiling,
        scope: &'a TenantScope,
        (ports, members): (&'a Ports, &'a dyn MembershipSource),
    ) -> Self {
        Self {
            member,
            context,
            actor_id,
            holding,
            scope,
            ports,
            members,
        }
    }

    /// The audit actor kind and id of the caller: what an invitation
    /// records as its inviter.
    pub(crate) fn actor(&self) -> (AuditActorKind, &'a str) {
        let kind = self
            .member
            .map_or(AuditActorKind::LocalOperator, |(principal, _)| {
                crate::principal::actor_kind(principal)
            });
        (kind, self.actor_id)
    }

    /// The memberships of `principal` (another than the caller: an
    /// invitation's inviter) as `tx` reads them now, robot ceiling applied.
    pub(crate) async fn memberships_of(
        &self,
        principal: &Principal,
        tx: &mut ManageTx,
    ) -> Result<Memberships> {
        self.members.effective_on(principal, tx).await
    }

    /// The key provider that seals and opens secrets;
    /// `Error::KeysUnavailable` when the service has none.
    pub(crate) fn keys(&self) -> Result<&'a dyn KeyProvider> {
        self.ports.keys()
    }

    /// The resolver webhook hosts are checked through.
    pub(crate) fn resolver(&self) -> &'a dyn HostResolver {
        &*self.ports.resolver
    }

    /// Nonblocking access to the configured history cache.
    pub(crate) fn metrics_history(&self) -> Option<&'a dyn MetricsHistoryReader> {
        self.ports.metrics_history.as_deref()
    }

    /// The runtime metrics reader, when wired by the host process.
    pub(crate) fn metrics(&self) -> Option<&'a dyn MetricsReader> {
        self.ports.metrics.as_deref()
    }

    /// The user or robot; `None` for the local operator, who holds every
    /// grant.
    pub fn principal(&self) -> Option<&'a Principal> {
        self.member.map(|(principal, _)| principal)
    }

    /// The authenticated holder's own memberships, absent on the local CLI.
    pub(crate) fn memberships(&self) -> Option<&'a Memberships> {
        self.member.map(|(_, memberships)| memberships)
    }

    /// What the caller holds at the command's target (every grant for the
    /// local operator).
    pub const fn held(&self) -> PermissionSet {
        self.holding.held()
    }

    /// Whether the caller may run `C` here: it holds the grant `C`'s row
    /// names. A row that names no grant shows nothing.
    pub(crate) fn may<C: Command>(&self) -> bool {
        C::ENTRY
            .requires()
            .permission()
            .is_some_and(|permission| self.held().contains(permission))
    }

    /// The roles the caller may assign at the command's target: the one
    /// role ceiling every role change checks.
    pub(crate) const fn ceiling(&self) -> RoleCeiling {
        self.holding
    }

    /// What the caller holds at another place of its scope: how a list
    /// filters by grant (`Requirement::FilterByGrant`).
    pub fn held_at(&self, place: &Admitted<'_>) -> PermissionSet {
        match self.member {
            Some((_, memberships)) => memberships.held_at(place),
            None => PermissionSet::ALL,
        }
    }

    /// Compile the list grant once. The local operator holds every grant.
    pub(crate) fn list_filter<T, F: Fn(&T) -> bool>(
        &self,
        compile: impl FnOnce(&'a Memberships) -> F,
    ) -> impl Fn(&T) -> bool {
        let filter = self.memberships().map(compile);
        move |row| filter.as_ref().is_none_or(|allows| allows(row))
    }

    /// The organizations and projects the caller may see: every store
    /// statement of the command takes it.
    pub const fn scope(&self) -> &'a TenantScope {
        self.scope
    }
}

/// Who calls and what it holds; never the ports.
impl std::fmt::Debug for Call<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Call")
            .field("member", &self.member)
            .field("actor_id", &self.actor_id)
            .field("holding", &self.holding)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

/// What a handler's `apply` made.
#[derive(Debug, Clone, PartialEq)]
pub struct Applied<T> {
    /// The command's answer.
    pub output: T,
    /// The auditable change (empty for a read).
    pub change: Change,
}

/// A store error, with a target the store no longer finds as the
/// `NotFound` the pipeline answers for one: the target can disappear
/// after scope resolution.
pub(crate) fn target_gone(error: StoreError) -> Error {
    match error {
        StoreError::DatasetNotFound(_) => Error::NotFound(Missing::Target(TargetLevel::Dataset)),
        StoreError::OrganizationNotFound => {
            Error::NotFound(Missing::Target(TargetLevel::Organization))
        }
        StoreError::ProjectNotFound => Error::NotFound(Missing::Target(TargetLevel::Project)),
        other => other.into(),
    }
}
