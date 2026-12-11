//! Running a command by its catalog name with JSON input: how the
//! `liberty` CLI and MCP call the service. Each catalog row carries its
//! [`Runner`] (`commands!` in `catalog/table.rs`), so dispatch is a lookup
//! in the catalog, never a second list of commands.
//!
//! Input is decoded before the pipeline scopes and authorizes the call, so
//! a refused input reaches no store and writes no audit row; its error
//! names the field and what was expected, never the value
//! (`InputError`).

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;

use liberty_store::Store;

use crate::catalog::{TargetLevel, catalog};
use crate::error::{Error, InputError, Missing, Result, ValidationError};
use crate::service::confirm::Confirm;
use crate::service::context::{CallContext, Mode, Outcome};
use crate::service::dispatch::{GroqExplainerBinding, ProjectReads};
use crate::service::handler::Handler;
use crate::service::pipeline::Service;
use crate::{Command, Target, content};

/// Decodes a row's input and runs it through the pipeline after
/// `Service::admit`.
pub(crate) type Runner = for<'a> fn(
    &'a Service,
    &'a CallContext,
    Value,
    Mode,
    Option<&'a Confirm>,
) -> BoxFuture<'a, Result<Outcome<Value>>>;

/// The [`Runner`] of command `C`.
pub(crate) fn runner<'a, C: Handler>(
    service: &'a Service,
    ctx: &'a CallContext,
    input: Value,
    mode: Mode,
    confirm: Option<&'a Confirm>,
) -> BoxFuture<'a, Result<Outcome<Value>>> {
    run_and_encode::<C, _>(service, ctx, input, mode, confirm, std::future::ready)
}

pub(crate) trait InvitationOutput {
    fn deliver(
        &mut self,
        mailer: &dyn crate::invites::InvitationMailer,
    ) -> impl Future<Output = ()> + Send;
}

impl InvitationOutput for crate::invites::Issued {
    async fn deliver(&mut self, mailer: &dyn crate::invites::InvitationMailer) {
        self.delivery = Some(mailer.send(self).await);
    }
}

impl InvitationOutput for crate::instance::AdminIssued {
    async fn deliver(&mut self, mailer: &dyn crate::invites::InvitationMailer) {
        self.delivery = Some(mailer.send_admin(self).await);
    }
}

/// Only Console issuance has a mail transport. A refusal, preview or failed
/// commit never reaches the relay. The one-time code survives an SMTP failure.
pub(crate) fn invitation_runner<'a, C: Handler<Output: InvitationOutput>>(
    service: &'a Service,
    ctx: &'a CallContext,
    input: Value,
    mode: Mode,
    confirm: Option<&'a Confirm>,
) -> BoxFuture<'a, Result<Outcome<Value>>> {
    run_and_encode::<C, _>(
        service,
        ctx,
        input,
        mode,
        confirm,
        move |mut issued| async move {
            if ctx.channel() == crate::Channel::Generated(crate::FrontEnd::Console)
                && let Some(mailer) = &service.mailer
            {
                issued.deliver(mailer.as_ref()).await;
            }
            issued
        },
    )
}

fn run_and_encode<'a, C: Handler, F: Future<Output = C::Output> + Send + 'a>(
    service: &'a Service,
    ctx: &'a CallContext,
    input: Value,
    mode: Mode,
    confirm: Option<&'a Confirm>,
    committed: impl FnOnce(C::Output) -> F + Send + 'a,
) -> BoxFuture<'a, Result<Outcome<Value>>> {
    Box::pin(async move {
        let cmd: C = decode(input)?;
        match service.proceed(ctx, cmd, mode, confirm).await? {
            Outcome::Applied(output) => serde_json::to_value(committed(output).await)
                .map(Outcome::Applied)
                .map_err(|source| Error::Output {
                    command: C::ENTRY.name(),
                    source,
                }),
            Outcome::WouldApply(event) => Ok(Outcome::WouldApply(event)),
        }
    })
}

pub(super) fn decode<C: Command>(input: Value) -> Result<C> {
    serde_path_to_error::deserialize(input)
        .map_err(|refused| ValidationError::Input(InputError::of(&refused)).into())
}

impl Service {
    /// Enable content reads on a dedicated project MCP service. The selection
    /// constrains all commands on this service, including discovery.
    #[must_use]
    pub fn with_project_reads(
        mut self,
        selection: content::Selection,
        store: Store,
        reader: impl content::Reader + 'static,
    ) -> Self {
        self.content = Some(ProjectReads {
            selection,
            store,
            reader: Box::new(reader),
        });
        self
    }

    /// Enable `groq.explain` through the shared data-plane query engine.
    /// Unlike [`with_project_reads`](Self::with_project_reads), this does not
    /// narrow the service to Content MCP commands.
    #[must_use]
    pub fn with_groq_explainer(
        mut self,
        store: Store,
        explainer: Arc<dyn content::GroqExplainer>,
    ) -> Self {
        self.groq_explainer = Some(GroqExplainerBinding { store, explainer });
        self
    }

    /// Restrict every command, including management reads, to the selected
    /// project. An issuer grant cannot become an unrestricted credential by
    /// being passed to a different transport or service. A session bound to
    /// a project (decision `2026-12-18-session-admission-fix`) acts on that
    /// project only, whatever the transport.
    pub(in crate::service) fn check_selection(
        &self,
        ctx: &CallContext,
        target: &Target,
    ) -> Result<()> {
        let selection = self.content.as_ref().map(|binding| &binding.selection);
        let selected = match (selection, ctx.granted_project()) {
            (None, None) => return Ok(()),
            (None, Some(id)) if ctx.bound_project().is_some() => id,
            (Some(content::Selection::Issuer), Some(id))
            | (Some(content::Selection::Local(id)), None)
                if ctx.mcp_caller().is_some() =>
            {
                id
            }
            _ => {
                return Err(Error::Forbidden {
                    missing: crate::Requirement::ContentRead,
                });
            }
        };
        match target {
            Target::Dataset(scope) if &scope.project == selected => Ok(()),
            Target::Project(id) if id == selected => Ok(()),
            _ => Err(Error::NotFound(Missing::Target(TargetLevel::Project))),
        }
    }

    /// Runs the command named `name` with `input` (its catalog row's input
    /// schema; unknown fields are refused). A destructive command on the
    /// `liberty` CLI or MCP runs only when `confirm` confirms the row it
    /// deletes.
    /// Finding the row is linear in the number of catalog rows.
    pub async fn run_named(
        &self,
        ctx: &CallContext,
        name: &str,
        input: Value,
        mode: Mode,
        confirm: Option<&Confirm>,
    ) -> Result<Outcome<Value>> {
        let entry = catalog()
            .iter()
            .find(|entry| entry.name().as_str() == name)
            .ok_or_else(|| Error::UnknownCommand {
                name: name.to_owned(),
            })?;
        self.admit(ctx, entry)?;
        (entry.runner())(self, ctx, input, mode, confirm).await
    }
}
