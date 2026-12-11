//! How a person reads the pipeline's [`ConfirmQuestion`], the one-field
//! form they answer, and how an answer is judged against the id the
//! pipeline deletes.

use liberty_manage::{Confirm, ConfirmAnswer, ConfirmQuestion};
use rmcp::model::{CallToolResult, ElicitResult, ElicitationAction, ElicitationSchema};
use serde_json::Value;

use crate::error::Error;
use crate::reply::{ToolErrorCode, tool_error};

/// The one form field a person types the id into.
pub(super) const FIELD: &str = "confirm";

/// What the person answered.
pub(crate) enum Confirmation {
    /// They typed the id: run the call with this confirmation.
    Confirmed(Confirm),
    /// Nothing runs; the tool's answer.
    Refused(CallToolResult),
}

/// The text the person reads.
pub(crate) fn message(question: &ConfirmQuestion) -> String {
    format!(
        "{} deletes {} in {}. Type its id to confirm.",
        question.command, question.subject, question.place
    )
}

/// The confirmation form `{confirm: string}`, required: flat and
/// primitive, as form elicitation requires. Built once at startup.
pub(crate) fn form() -> Result<ElicitationSchema, Error> {
    ElicitationSchema::builder()
        .required_string(FIELD)
        .build()
        .map_err(|problem| Error::ConfirmForm { problem })
}

/// The answer to a client that cannot be asked at all.
pub(crate) fn unavailable(tool: &str) -> CallToolResult {
    tool_error(
        ToolErrorCode::ConfirmationUnavailable,
        &format!(
            "{tool} needs a person to confirm, and this client cannot ask one (no elicitation support). Nothing was deleted. Use a client with elicitation, or the `liberty` CLI with --confirm <id>."
        ),
    )
}

/// Judges `answer`: confirmed only when the person accepted and typed
/// exactly the id `asked` names; the confirmation carries the row it was
/// asked about.
pub(super) fn judge(answer: &ElicitResult, asked: ConfirmAnswer) -> Confirmation {
    match answer.action {
        ElicitationAction::Accept => {
            let typed = answer
                .content
                .as_ref()
                .and_then(|content| content.get(FIELD))
                .and_then(Value::as_str);
            if typed == Some(asked.subject.as_str()) {
                Confirmation::Confirmed(Confirm::Answered(asked))
            } else {
                Confirmation::Refused(tool_error(
                    ToolErrorCode::ConfirmationMismatch,
                    &format!(
                        "the typed id did not match {}; nothing was deleted",
                        asked.subject
                    ),
                ))
            }
        }
        ElicitationAction::Decline | ElicitationAction::Cancel => {
            Confirmation::Refused(tool_error(
                ToolErrorCode::ConfirmationCancelled,
                "cancelled by the user; nothing was deleted",
            ))
        }
        // `ElicitationAction` is `#[non_exhaustive]`: an action this rmcp
        // does not know is no consent.
        _ => Confirmation::Refused(tool_error(
            ToolErrorCode::ConfirmationFailed,
            "unrecognised confirmation answer; nothing was deleted",
        )),
    }
}
