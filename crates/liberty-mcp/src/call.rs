//! One `tools/call`: find the row, authenticate, split off `dry_run`, run
//! through the gateway (with a person's confirmation for a destructive
//! apply, inline or by round trip), and shape the answer.

use liberty_core::ProjectId;
use liberty_manage::{
    CatalogEntry, Confirm, Effect, Error as ManageError, Mode, Outcome, ValidationError,
};
use rmcp::model::{CallToolRequestParams, CallToolResponse, InputResponses, JsonObject};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer};
use serde::Deserialize as _;
use serde_json::Value;

use crate::confirm::{self, Binding, Channel, Confirmation};
use crate::gateway::{CommandCall, Gateway};
use crate::principal::Calling;
use crate::reply;
use crate::server::{DiscoveryScope, McpServer, ToolSet};
use crate::tools::DRY_RUN;

/// The result of the pipeline, or an answer that ends the call before it.
enum Step {
    Ran(liberty_manage::Result<Outcome<Value>>),
    Answer(CallToolResponse),
}

/// One call's command, input and caller.
struct Attempt<'a, C> {
    tool: &'a str,
    entry: &'static CatalogEntry,
    calling: Calling<C>,
    input: Value,
    mode: Mode,
}

impl<G: Gateway> McpServer<G> {
    /// Answers one `tools/call`.
    pub(crate) async fn call(
        &self,
        request: CallToolRequestParams,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let tool = request.name.as_ref();
        let entry = self.table.entry(tool).ok_or_else(reply::unknown_tool)?;
        let calling = self.principal.caller(&*self.gateway, context).await?;
        let mut input = request.arguments.clone().unwrap_or_default();
        let mode = match self.call_mode(entry, &mut input) {
            Ok(mode) => mode,
            Err(refused) => {
                return reply::refusal(&ManageError::Invalid(refused), tool).map(Into::into);
            }
        };
        let attempt = Attempt {
            tool,
            entry,
            calling,
            input: Value::Object(input),
            mode,
        };
        let step = match &request.request_state {
            Some(state) => {
                self.retry(context, attempt, state, request.input_responses.as_ref())
                    .await?
            }
            None => self.first(context, attempt).await?,
        };
        let outcome = match step {
            Step::Answer(answer) => return Ok(answer),
            Step::Ran(outcome) => outcome,
        };
        tracing::info!(tool, ok = outcome.is_ok(), "MCP tool call");
        match outcome {
            Ok(outcome) => reply::outcome(outcome, self.limits.max_result_bytes),
            Err(error) => reply::refusal(&error, tool),
        }
        .map(Into::into)
    }

    /// The project binding is a server restriction even when the caller
    /// has broader grants. Reuse the catalog field's typed id parser.
    fn call_mode(
        &self,
        entry: &CatalogEntry,
        input: &mut JsonObject,
    ) -> Result<Mode, ValidationError> {
        if let ToolSet::Discovery {
            scope: DiscoveryScope::Project(project) | DiscoveryScope::ProjectContent(project),
            ..
        } = &self.tools
        {
            let field = "project";
            match input.get(field).map(ProjectId::deserialize) {
                Some(Ok(id)) if &id == project => {}
                _ => {
                    return Err(ValidationError::Field {
                        field,
                        reason: "use the project configured for this connection".to_owned(),
                    });
                }
            }
        }
        take_dry_run(entry, input)
    }

    /// The first call: run, and when the pipeline asks for confirmation,
    /// ask the person the way this client can be asked.
    async fn first(
        &self,
        context: &RequestContext<RoleServer>,
        attempt: Attempt<'_, G::Caller>,
    ) -> Result<Step, ErrorData> {
        let ran = self.run(context, &attempt, None).await?;
        let Err(ManageError::ConfirmationRequired(question)) = ran else {
            return Ok(Step::Ran(ran));
        };
        let Some(confirmations) = self.tools.confirmations() else {
            return Ok(Step::Answer(confirm::unavailable(attempt.tool).into()));
        };
        let answer = match confirm::channel(context) {
            Channel::Unavailable => confirm::unavailable(attempt.tool).into(),
            Channel::RoundTrip => {
                let binding = Binding::new(&attempt.calling.token, attempt.tool, &attempt.input);
                confirmations
                    .seal
                    .ask(&question, &confirmations.form, &binding)?
                    .into()
            }
            Channel::Session => {
                let ttl = self.limits.confirm_ttl;
                match confirm::ask(&context.peer, &question, &confirmations.form, ttl).await {
                    Confirmation::Refused(answer) => answer.into(),
                    Confirmation::Confirmed(confirm) => {
                        // The person may have taken up to `ttl`: a token
                        // revoked meanwhile stops here.
                        let calling = attempt.calling.again(&*self.gateway).await?;
                        let attempt = Attempt { calling, ..attempt };
                        let ran = self.run(context, &attempt, Some(&confirm)).await?;
                        return Ok(Step::Ran(ran));
                    }
                }
            }
        };
        Ok(Step::Answer(answer))
    }

    /// The call again with the sealed state and the person's answer (round
    /// trip). Its caller was authenticated for this request.
    async fn retry(
        &self,
        context: &RequestContext<RoleServer>,
        attempt: Attempt<'_, G::Caller>,
        state: &str,
        responses: Option<&InputResponses>,
    ) -> Result<Step, ErrorData> {
        let Some(confirmations) = self.tools.confirmations() else {
            return Err(ErrorData::invalid_params(
                "read-only tools have no confirmation state",
                None,
            ));
        };
        let binding = Binding::new(&attempt.calling.token, attempt.tool, &attempt.input);
        match confirmations.seal.answer(state, responses, &binding)? {
            Confirmation::Refused(answer) => Ok(Step::Answer(answer.into())),
            Confirmation::Confirmed(confirm) => Ok(Step::Ran(
                self.run(context, &attempt, Some(&confirm)).await?,
            )),
        }
    }

    /// Runs one command, or answers a protocol error when the client
    /// cancelled first. Dropping the future rolls back an open transaction,
    /// but a commit already sent may still land, so the answer claims
    /// neither outcome.
    async fn run(
        &self,
        context: &RequestContext<RoleServer>,
        attempt: &Attempt<'_, G::Caller>,
        confirm: Option<&Confirm>,
    ) -> Result<liberty_manage::Result<Outcome<Value>>, ErrorData> {
        let call = CommandCall {
            name: attempt.entry.name(),
            input: attempt.input.clone(),
            mode: attempt.mode,
            confirm,
        };
        let calling = &attempt.calling;
        tokio::select! {
            outcome = self.gateway.run(&calling.caller, calling.client, call) => Ok(outcome),
            () = context.ct.cancelled() => Err(ErrorData::invalid_request(CANCELLED, None)),
        }
    }
}

/// The answer to a cancelled call: its outcome is unknown.
pub(crate) const CANCELLED: &str = "the call was cancelled; it may or may not have been applied, so read the current state before retrying";

/// The mode the adapter's `dry_run` flag asks for, removed from `input`;
/// refused when it is not a boolean.
/// Reads have no such flag: there it stays, and the command refuses it as
/// an unknown field.
fn take_dry_run(entry: &CatalogEntry, input: &mut JsonObject) -> Result<Mode, ValidationError> {
    if entry.effect() == Effect::Read {
        return Ok(Mode::Apply);
    }
    match input.remove(DRY_RUN) {
        None | Some(Value::Bool(false)) => Ok(Mode::Apply),
        Some(Value::Bool(true)) => Ok(Mode::DryRun),
        Some(_) => Err(ValidationError::Field {
            field: DRY_RUN,
            reason: "expected a boolean".to_owned(),
        }),
    }
}
