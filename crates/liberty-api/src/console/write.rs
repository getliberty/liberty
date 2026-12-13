//! One route per opted-in catalog write or destructive command. The body is
//! a [`WriteRequest`]: a dry run answers the plan; a destructive apply runs
//! only with a person's answer to the pipeline's question, which the
//! pipeline compares with the row as it is then (`Confirm::Answered`). The
//! service rechecks exposure, scope, project grants, the role ceiling and
//! rate limits on every request. Console admission grants no permissions.
//! Results may carry a secret answered once (an invite
//! code): nothing here logs a body.
//!
//! Human review: CSRF (the browser guard), privilege, confirmation, secrets.

use std::sync::Arc;

use axum::extract::{State, rejection::JsonRejection};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, post};
use axum::{Extension, Json};
use http::StatusCode;
use liberty_manage::{
    CallContext, CatalogEntry, Confirm, Effect, Error, Mode, Outcome, ValidationError,
};

use super::Console;
use super::envelope::{Applied, ConfirmationNeeded, Planned, Refusal, RefusalCode, WriteRequest};

pub(super) fn route(entry: &'static CatalogEntry) -> MethodRouter<Arc<Console>> {
    post(
        move |State(state): State<Arc<Console>>,
              Extension(context): Extension<CallContext>,
              body: Result<Json<WriteRequest>, JsonRejection>| async move {
            let request = match body {
                Ok(Json(request)) => request,
                Err(rejection) => return super::browser::rejected_json(&rejection).into_response(),
            };
            if request.confirm.is_some() && entry.effect() != Effect::Destructive {
                // Only a destructive command asks; an answer elsewhere is a
                // client bug, not something to ignore.
                return StatusCode::BAD_REQUEST.into_response();
            }
            let mode = if request.dry_run {
                Mode::DryRun
            } else {
                Mode::Apply
            };
            let confirm = request.confirm.map(Confirm::Answered);
            let name = entry.name().as_str();
            match state
                .service
                .run_named(&context, name, request.input, mode, confirm.as_ref())
                .await
            {
                Ok(outcome) => answered(outcome),
                Err(error) => refused(error),
            }
        },
    )
}

fn answered(outcome: Outcome<serde_json::Value>) -> Response {
    match outcome {
        Outcome::Applied(result) => Json(Applied { result }).into_response(),
        Outcome::WouldApply(plan) => Json(Planned { plan }).into_response(),
    }
}

/// A refusal the person can act on answers 409 (or 400 for a refused
/// value) with a body; every other one answers as a read's does
/// (`commands::failure`). The message is the one the HTTP API and MCP
/// already answer. An input that does not decode keeps its bare 400: the
/// console sends only what the contract describes.
fn refused(error: Error) -> Response {
    if let Error::ConfirmationRequired(confirmation) = error {
        let body = ConfirmationNeeded { confirmation };
        return (StatusCode::CONFLICT, Json(body)).into_response();
    }
    let body = match &error {
        Error::Conflict(_) => Refusal::of(RefusalCode::Conflict, &error),
        Error::ConfirmationStale { .. } => Refusal::of(RefusalCode::ConfirmationStale, &error),
        // The field travels apart, so the console can show the reason under it.
        Error::Invalid(ValidationError::Field { field, reason }) => Refusal {
            code: RefusalCode::Invalid,
            message: reason.clone(),
            field: Some(*field),
        },
        // Its message says to configure a key file or leave the secret out.
        Error::KeysUnavailable => Refusal::of(RefusalCode::Invalid, &error),
        _ => return super::commands::failure(&error),
    };
    (error.wire_code().status(), Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use http_body_util::BodyExt as _;
    use liberty_manage::{
        CommandName, ConfirmQuestion, Conflict, RowIdentity, Subject, Target, catalog,
    };
    use serde_json::{Value, json};

    use super::*;

    async fn body(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn revoke() -> CommandName {
        let entry = catalog()
            .iter()
            .find(|e| e.name().as_str() == "invite.revoke");
        entry.unwrap().name()
    }

    #[tokio::test]
    async fn a_confirmation_question_names_command_subject_place_and_row() {
        let question = ConfirmQuestion {
            command: revoke(),
            subject: Subject::Invite("i1".parse().unwrap()),
            place: Target::Project("p1".parse().unwrap()),
            identity: RowIdentity::created_at(5),
        };
        let identity = serde_json::to_value(question.identity).unwrap();
        let error = Error::ConfirmationRequired(Box::new(question));
        let (status, json) = body(refused(error)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            json,
            json!({"confirmation": {
                "command": "invite.revoke", "subject": "i1", "place": "p1", "identity": identity
            }})
        );
    }

    #[tokio::test]
    async fn conflicts_and_stale_confirmations_answer_409_with_a_code() {
        let conflict = Error::Conflict(Conflict::PendingInvitation);
        let (status, json) = body(refused(conflict)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(json["code"], "conflict");
        assert!(
            json["message"]
                .as_str()
                .unwrap()
                .contains("pending invitation")
        );
        let stale = Error::ConfirmationStale {
            command: revoke(),
            subject: Subject::Invite("i1".parse().unwrap()),
        };
        let (status, json) = body(refused(stale)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(json["code"], "confirmationStale");
    }

    #[tokio::test]
    async fn a_refused_value_answers_400_naming_its_field_and_rule() {
        let invalid = Error::Invalid(ValidationError::Field {
            field: "url",
            reason: "Hostname not allowed".to_owned(),
        });
        let (status, json) = body(refused(invalid)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            json,
            json!({"code": "invalid", "field": "url", "message": "Hostname not allowed"})
        );
        let (status, json) = body(refused(Error::KeysUnavailable)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], "invalid");
        assert!(
            json["message"]
                .as_str()
                .unwrap()
                .contains("LIBERTY_KEY_FILE")
        );
        assert!(json.get("field").is_none());
    }

    #[tokio::test]
    async fn tenant_refusals_stay_an_empty_404_and_quotas_429() {
        for error in [
            Error::AboveRoleCeiling {
                role: "administrator".to_owned(),
            },
            Error::NotFound(liberty_manage::Missing::Invitation),
        ] {
            let (status, json) = body(refused(error)).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(json, Value::Null, "no body");
        }
        let (status, _) = body(refused(Error::TooManyPending { limit: 10 })).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    }
}
