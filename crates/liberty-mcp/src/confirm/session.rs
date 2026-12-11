//! A session client (protocol ≤ 2025-11-25) is asked inline, within the
//! same `tools/call`, with `peer.create_elicitation_with_timeout`.

use std::time::Duration;

use rmcp::model::{ElicitRequestParams, ElicitationSchema};
use rmcp::service::Peer;
use rmcp::{RoleServer, ServiceError};

use liberty_manage::ConfirmQuestion;

use super::question::{Confirmation, judge, message};
use crate::reply::{ToolErrorCode, tool_error};

/// Asks the person behind `peer` the question, with `form`, for `ttl`.
pub(crate) async fn ask(
    peer: &Peer<RoleServer>,
    question: &ConfirmQuestion,
    form: &ElicitationSchema,
    ttl: Duration,
) -> Confirmation {
    let request = ElicitRequestParams::FormElicitationParams {
        meta: None,
        message: message(question),
        requested_schema: form.clone(),
    };
    match peer
        .create_elicitation_with_timeout(request, Some(ttl))
        .await
    {
        Ok(answer) => judge(&answer, question.answered()),
        Err(ServiceError::Timeout { .. }) => Confirmation::Refused(tool_error(
            ToolErrorCode::ConfirmationUnanswered,
            "the confirmation was not answered in time; nothing was deleted",
        )),
        Err(failure) => {
            tracing::warn!(command = %question.command, error = %failure, "confirmation request failed");
            Confirmation::Refused(tool_error(
                ToolErrorCode::ConfirmationFailed,
                "the client could not ask for confirmation (transport or client error); nothing was deleted",
            ))
        }
    }
}
