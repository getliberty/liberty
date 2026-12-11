//! The [`Gateway`] port and its production adapter, [`ManageGateway`].
//! Each call reuses the memberships resolved when authenticating that call.

use std::sync::Arc;

use liberty_manage::{
    ClientKey, CommandName, Confirm, Mode, Outcome, RequestId, ResolvedCaller, Service,
};
use serde_json::Value;

use crate::auth::{AuthFailure, Authenticator, BearerToken};

/// One catalog command to run, as a tool call names it.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandCall<'a> {
    /// The catalog row.
    pub name: CommandName,
    /// Its input, without the adapter's own `dry_run` flag.
    pub input: Value,
    /// Apply, or plan only.
    pub mode: Mode,
    /// A person's confirmation of a destructive command: always
    /// `Confirm::Answered`, from an elicitation answer.
    pub confirm: Option<&'a Confirm>,
}

/// Authenticate a presented token, run a catalog command.
pub trait Gateway: Send + Sync + 'static {
    /// Who calls, once authenticated.
    type Caller: Clone + Send + Sync + 'static;

    /// The caller `token` proves, or why it proves none.
    fn authenticate(
        &self,
        token: &BearerToken,
    ) -> impl Future<Output = Result<Self::Caller, AuthFailure>> + Send;

    /// Runs `call` for `caller` from `client` through the management
    /// pipeline.
    fn run(
        &self,
        caller: &Self::Caller,
        client: ClientKey,
        call: CommandCall<'_>,
    ) -> impl Future<Output = liberty_manage::Result<Outcome<Value>>> + Send;
}

/// The gateway over the real management [`Service`].
pub struct ManageGateway<A> {
    service: Arc<Service>,
    auth: A,
}

impl<A: Authenticator> ManageGateway<A> {
    /// A gateway running commands on `service`, resolving tokens with `auth`.
    pub const fn new(service: Arc<Service>, auth: A) -> Self {
        Self { service, auth }
    }
}

impl<A: Authenticator> Gateway for ManageGateway<A> {
    type Caller = ResolvedCaller;

    fn authenticate(
        &self,
        token: &BearerToken,
    ) -> impl Future<Output = Result<ResolvedCaller, AuthFailure>> + Send {
        self.auth.authenticate(token)
    }

    async fn run(
        &self,
        caller: &ResolvedCaller,
        client: ClientKey,
        call: CommandCall<'_>,
    ) -> liberty_manage::Result<Outcome<Value>> {
        let ctx = caller.clone().into_mcp_context(RequestId::new(), client);
        self.service
            .run_named(
                &ctx,
                call.name.as_str(),
                call.input,
                call.mode,
                call.confirm,
            )
            .await
    }
}
