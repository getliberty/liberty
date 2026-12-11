//! `groq.explain` dispatch: authorizes management dataset read access on a
//! short transaction (releasing it before data-plane execution), resolves live
//! direct project membership (`Authenticated::project_identity`), and executes
//! through the shared data-plane [`GroqExplainer`] port.
//! Human review: auth, project isolation, grant enforcement.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use liberty_store::Store;
use serde_json::Value;

use super::named::decode;
use crate::audit::Subject;
use crate::catalog::{Command, Requirement};
use crate::command::content;
use crate::error::{Error, Result};
use crate::service::confirm::Confirm;
use crate::service::context::{CallContext, Mode, Outcome};
use crate::service::handler::Validate as _;
use crate::service::pipeline::Service;
use crate::tenancy::Target;

pub(crate) struct GroqExplainerBinding {
    pub(crate) store: Store,
    pub(crate) explainer: Arc<dyn content::GroqExplainer>,
}

/// Authorize management dataset read access without holding a management
/// transaction across GROQ execution, then resolve live direct project
/// membership and delegate to the shared data-plane query engine.
pub(crate) fn groq_explain_runner<'a, C>(
    service: &'a Service,
    ctx: &'a CallContext,
    input: Value,
    _mode: Mode,
    _confirm: Option<&'a Confirm>,
) -> BoxFuture<'a, Result<Outcome<Value>>>
where
    C: Command<Output = content::ExplainResult> + Into<content::Explain>,
{
    Box::pin(async move {
        let cmd: C = decode(input)?;
        let target = cmd.target();
        let subject = Subject::from(target.clone());
        service
            .authorize_read(ctx, &C::ENTRY, &target, subject)
            .await?;
        let Target::Dataset(scope) = target else {
            return Err(Error::NotOffered {
                command: C::ENTRY.name(),
                channel: ctx.channel(),
            });
        };
        let explain: content::Explain = cmd.into();
        explain.validate()?;
        let binding = service
            .groq_explainer
            .as_ref()
            .ok_or_else(|| Error::NotOffered {
                command: C::ENTRY.name(),
                channel: ctx.channel(),
            })?;
        let caller = ctx.authenticated().ok_or(Error::Forbidden {
            missing: Requirement::ContentRead,
        })?;
        let identity = caller
            .project_identity(&binding.store, &scope.project)
            .await
            .map_err(|source| Error::ContentRead(Box::new(source)))?
            .ok_or(Error::Forbidden {
                missing: Requirement::ContentRead,
            })?;
        let output = binding.explainer.explain(identity, scope, explain).await?;
        serde_json::to_value(output)
            .map(Outcome::Applied)
            .map_err(|source| Error::Output {
                command: C::ENTRY.name(),
                source,
            })
    })
}
