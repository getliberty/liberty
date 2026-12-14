//! The local operator's management calls: `liberty` commands that run a
//! catalog command through the management pipeline as the local operator.
//! Only the OS supplies the actor id (the effective Unix user id); the
//! pipeline authorizes, confirms and commits the change with its audit
//! record. Human review: auth.

use std::sync::Arc;

use anyhow::{Context as _, bail};
use liberty_core::Limits;
use liberty_manage::instance::MetricsReader;
use liberty_manage::secrets::KeyProvider;
use liberty_manage::{CallContext, Confirm, Handler, LocalCli, Mode, Outcome, Service};
use liberty_store::Store;

use crate::database::{DatabaseConfig, management_service};

/// The store of `database`, refused until its schema is migrated.
pub(crate) async fn connect(database: &DatabaseConfig) -> anyhow::Result<Store> {
    let store = database.connect().await?;
    store
        .ensure_migrated()
        .await
        .context("check the schema with `liberty migrate`")?;
    Ok(store)
}

/// Applies `command` on `store` as the local operator; `confirm` is the
/// typed id a destructive command needs.
pub(crate) async fn apply<C: Handler>(
    store: &Store,
    command: C,
    confirm: Option<Confirm>,
) -> anyhow::Result<C::Output> {
    Operator::new(store)?.apply(command, confirm.as_ref()).await
}

/// The local operator on one store, for a `liberty` command that makes
/// several calls (`liberty audit prune`): one service, so the calls share
/// its rate limits.
pub(crate) struct Operator {
    service: Service,
    ctx: CallContext,
}

impl Operator {
    /// The local operator's service on `store`, without keys (its
    /// commands seal nothing until [`Self::with_keys`]).
    pub(crate) fn new(store: &Store) -> anyhow::Result<Self> {
        Ok(Self {
            service: management_service(store, &Limits::DEFAULT, None)?,
            ctx: local_context()?,
        })
    }

    /// This operator sealing with `keys` (`liberty key`, which reads the
    /// registry before it knows which key file to use).
    #[must_use]
    pub(crate) fn with_keys(self, keys: Arc<dyn KeyProvider>) -> Self {
        Self {
            service: self.service.with_keys(keys),
            ctx: self.ctx,
        }
    }

    /// This operator sampling runtime metrics with `metrics`.
    #[must_use]
    pub(crate) fn with_metrics(self, metrics: Arc<dyn MetricsReader>) -> Self {
        Self {
            service: self.service.with_metrics(metrics),
            ctx: self.ctx,
        }
    }

    /// Runs `command` in `mode`.
    pub(crate) async fn run<C: Handler>(
        &self,
        command: C,
        mode: Mode,
        confirm: Option<&Confirm>,
    ) -> liberty_manage::Result<Outcome<C::Output>> {
        // Boxed: the pipeline's future is large, and every `liberty`
        // command future embeds it (`clippy::large_futures`).
        Box::pin(self.service.run(&self.ctx, command, mode, confirm)).await
    }

    /// Applies `command`.
    pub(crate) async fn apply<C: Handler>(
        &self,
        command: C,
        confirm: Option<&Confirm>,
    ) -> anyhow::Result<C::Output> {
        let Outcome::Applied(output) = self.run(command, Mode::Apply, confirm).await? else {
            bail!("{} was planned, not applied", C::ENTRY.name());
        };
        Ok(output)
    }
}

fn local_context() -> anyhow::Result<CallContext> {
    #[cfg(unix)]
    let uid = Some(rustix::process::geteuid().as_raw());
    #[cfg(not(unix))]
    let uid: Option<u32> = None;

    let uid = uid.context("local management requires a trusted local Unix user id")?;
    Ok(CallContext::local_cli(
        LocalCli::claim(),
        format!("uid:{uid}"),
    ))
}
