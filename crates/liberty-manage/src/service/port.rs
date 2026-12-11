//! The pipeline's I/O: a principal's memberships through the
//! [`MembershipSource`] port (task MF2 adapts the store's membership
//! tables), and the store's tenant-scoped management catalog
//! (`liberty_store::ManageCatalog`) on one transaction per call,
//! [`ManageTx`].
//!
//! Two more ports serve the webhook commands ([`Ports`]): the key
//! provider that seals and opens their secrets, and the resolver their
//! URLs are checked through.
//!
//! A command gets only the transaction's connection, for the scoped
//! statements; the audit row and the commit stay with the pipeline, which
//! alone holds the store's `ScopeIssuer` (the capability to resolve scopes
//! and write audit rows).

use std::sync::Arc;

use futures_util::future::BoxFuture;
use liberty_store::ManageCatalog;
use sqlx::{PgConnection, Postgres, Transaction};

use crate::command::instance::{MetricsHistoryReader, MetricsReader};
use crate::error::{Error, Result};
use crate::policy::Memberships;
use crate::principal::Principal;
use crate::secrets::KeyProvider;
use crate::webhook::{HostResolver, SystemResolver};

/// Where a principal's memberships come from.
pub trait MembershipSource: Send + Sync {
    /// Every membership of `principal`.
    fn memberships<'a>(&'a self, principal: &'a Principal) -> BoxFuture<'a, Result<Memberships>>;

    /// Every membership of `principal` as the call's transaction `tx` reads
    /// them: the pipeline asks after it locked the call's tenant, so a
    /// change committed while the call waited is the one it sees. The
    /// default asks [`memberships`](Self::memberships), for a source that
    /// keeps them outside the database; the store's reads on `tx`, so a
    /// call holding a lock never waits for a second connection.
    fn memberships_on<'a>(
        &'a self,
        principal: &'a Principal,
        _tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Memberships>> {
        self.memberships(principal)
    }
}

impl dyn MembershipSource + '_ {
    /// Resolve once for either a fresh command or a pre-resolved caller.
    /// A custom membership source may return unprojected robot roles.
    pub(crate) async fn effective(&self, principal: &Principal) -> Result<Memberships> {
        self.memberships(principal).await?.effective_for(principal)
    }

    /// [`effective`](Self::effective), read on `tx`.
    pub(crate) async fn effective_on(
        &self,
        principal: &Principal,
        tx: &mut ManageTx,
    ) -> Result<Memberships> {
        self.memberships_on(principal, tx)
            .await?
            .effective_for(principal)
    }
}

/// The transaction of one management call. Dropping it without the
/// pipeline's commit rolls it back.
#[derive(Debug)]
pub struct ManageTx(Transaction<'static, Postgres>);

impl ManageTx {
    pub(crate) async fn begin(catalog: &ManageCatalog) -> Result<Self> {
        Ok(Self(catalog.begin().await?))
    }

    /// The connection a command runs `ManageCatalog`'s scoped statements on.
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.0
    }

    pub(crate) async fn commit(self) -> Result<()> {
        Ok(self
            .0
            .commit()
            .await
            .map_err(liberty_store::StoreError::from)?)
    }
}

/// The service's ports beyond the store: the key-encryption keys (none
/// until the operator configures a key file) and the host resolver (the
/// system's by default).
pub(crate) struct Ports {
    pub(crate) keys: Option<Arc<dyn KeyProvider>>,
    pub(crate) resolver: Arc<dyn HostResolver>,
    pub(crate) metrics_history: Option<Arc<dyn MetricsHistoryReader>>,
    pub(crate) metrics: Option<Arc<dyn MetricsReader>>,
}

/// Whether keys are configured; never the keys.
impl std::fmt::Debug for Ports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ports")
            .field("keys", &self.keys.is_some())
            .field("metrics_history", &self.metrics_history.is_some())
            .field("metrics", &self.metrics.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            keys: None,
            resolver: Arc::new(SystemResolver),
            metrics_history: None,
            metrics: None,
        }
    }
}

impl Ports {
    /// The key provider; [`Error::KeysUnavailable`] when none is
    /// configured.
    pub(crate) fn keys(&self) -> Result<&dyn KeyProvider> {
        self.keys.as_deref().ok_or(Error::KeysUnavailable)
    }
}
