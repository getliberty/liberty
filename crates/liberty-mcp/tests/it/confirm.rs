//! A destructive apply runs only with the id a person typed, after a
//! question that names where that id lives; the confirmation carries the
//! row the question was about.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use liberty_manage::{
    Confirm, ConfirmAnswer, ConfirmQuestion, Error, Mode, Outcome, RowIdentity, Subject, Target,
};
use rmcp::model::{CallToolResult, ElicitResult, ElicitationAction};
use serde_json::{Value, json};

use crate::support::{Client, FakeGateway, call, connect, error_code, typed};

/// A gateway that, like the pipeline, deletes dataset `production` of
/// project `project`, row 1, once a person confirmed that row.
pub(crate) fn pipeline(project: &'static str) -> Arc<FakeGateway> {
    pipeline_of(project, Arc::new(AtomicI64::new(1)))
}

/// [`pipeline`] over the row `row` holds now: a test re-creates the
/// dataset by changing it.
pub(crate) fn pipeline_of(project: &'static str, row: Arc<AtomicI64>) -> Arc<FakeGateway> {
    FakeGateway::answering(move |call| {
        let current = RowIdentity::key(row.load(Ordering::SeqCst));
        let subject = Subject::Dataset(id(json!("production")));
        match (call.mode, call.confirm) {
            (Mode::Apply, Some(Confirm::Answered(answer)))
                if answer.subject == subject.to_string() =>
            {
                if answer.identity == current {
                    Ok(Outcome::Applied(json!({"deleted": true})))
                } else {
                    Err(Error::ConfirmationStale {
                        command: call.name,
                        subject,
                    })
                }
            }
            (Mode::Apply, _) => Err(Error::ConfirmationRequired(Box::new(ConfirmQuestion {
                command: call.name,
                subject,
                place: Target::Dataset(id(json!({"project": project, "dataset": "production"}))),
                identity: current,
            }))),
            (Mode::DryRun, _) => Ok(Outcome::Applied(json!({}))),
        }
    })
}

/// The confirmation a person's answer `production` about row 1 makes.
pub(crate) fn answered() -> Confirm {
    Confirm::Answered(ConfirmAnswer {
        subject: "production".to_owned(),
        identity: RowIdentity::key(1),
    })
}

fn id<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("a valid id")
}

async fn delete_with(client: Client, arguments: Value) -> (CallToolResult, Vec<Option<Confirm>>) {
    delete_on(pipeline("pa"), client, arguments).await
}

async fn delete_on(
    gateway: Arc<FakeGateway>,
    client: Client,
    arguments: Value,
) -> (CallToolResult, Vec<Option<Confirm>>) {
    let connected = connect(gateway.clone(), client).await;
    let result = call(&connected, "dataset_delete", arguments)
        .await
        .expect("call");
    (result, gateway.confirms())
}

#[tokio::test]
async fn destructive_without_elicitation_support_is_tool_error_and_nothing_runs() {
    let (result, confirms) = delete_with(Client::default(), json!({})).await;
    assert_eq!(error_code(&result), "confirmation_unavailable");
    assert_eq!(confirms, vec![None], "only the unconfirmed attempt ran");
}

#[tokio::test]
async fn destructive_confirmed_through_legacy_elicitation_runs_once() {
    let (result, confirms) = delete_with(Client::answering(typed("production")), json!({})).await;
    assert_eq!(result.is_error, Some(false));
    assert_eq!(confirms, vec![None, Some(answered())]);
}

#[tokio::test]
async fn elicitation_message_names_the_scope_and_holds_only_ids() {
    let mut messages = Vec::new();
    for project in ["pa", "pb"] {
        let client = Client::answering(typed("production"));
        delete_on(pipeline(project), client.clone(), json!({})).await;
        messages.extend(client.asked.lock().expect("lock").clone());
    }
    assert_eq!(
        messages,
        [
            "dataset.delete deletes production in pa/production. Type its id to confirm.",
            "dataset.delete deletes production in pb/production. Type its id to confirm.",
        ]
    );
}

#[tokio::test]
async fn token_revoked_during_elicitation_runs_nothing() {
    let gateway = pipeline("pa");
    let client = Client {
        revoke: Some(gateway.clone()),
        ..Client::answering(typed("production"))
    };
    let connected = connect(gateway.clone(), client).await;
    let refused = call(&connected, "dataset_delete", json!({})).await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(
        gateway.confirms(),
        vec![None],
        "the confirmed run never started"
    );
}

#[tokio::test]
async fn declined_or_cancelled_elicitation_runs_nothing() {
    for action in [ElicitationAction::Decline, ElicitationAction::Cancel] {
        let (result, confirms) =
            delete_with(Client::answering(ElicitResult::new(action)), json!({})).await;
        assert_eq!(error_code(&result), "confirmation_cancelled");
        assert_eq!(confirms, vec![None]);
    }
}

#[tokio::test]
async fn mismatched_typed_id_runs_nothing() {
    let (result, confirms) =
        delete_with(Client::answering(typed("something-else")), json!({})).await;
    assert_eq!(error_code(&result), "confirmation_mismatch");
    assert_eq!(confirms, vec![None]);
}

#[tokio::test]
async fn model_supplied_confirm_is_never_passed_as_confirmation() {
    let (result, confirms) = delete_with(Client::default(), json!({"confirm": "production"})).await;
    assert_eq!(error_code(&result), "confirmation_unavailable");
    assert_eq!(confirms, vec![None]);
}

#[tokio::test]
async fn org_delete_and_project_delete_elicit_and_reject_stale_confirmation() {
    for (tool_name, subject, place, args) in [
        (
            "org_delete",
            Subject::Organization("acme".parse().unwrap()),
            Target::Organization("acme".parse().unwrap()),
            json!({"organization": "acme"}),
        ),
        (
            "project_delete",
            Subject::Project("p1".parse().unwrap()),
            Target::Project("p1".parse().unwrap()),
            json!({"project": "p1"}),
        ),
    ] {
        let id_str = subject.to_string();
        let identity = RowIdentity::created_at(42);
        let subj = subject.clone();
        let pl = place.clone();
        let gateway = FakeGateway::answering(move |call| match (call.mode, call.confirm) {
            (Mode::Apply, Some(Confirm::Answered(answer)))
                if answer.subject == subj.to_string() && answer.identity == identity =>
            {
                Ok(Outcome::Applied(json!(null)))
            }
            (Mode::Apply, Some(Confirm::Answered(_))) => Err(Error::ConfirmationStale {
                command: call.name,
                subject: subj.clone(),
            }),
            (Mode::Apply, _) => Err(Error::ConfirmationRequired(Box::new(ConfirmQuestion {
                command: call.name,
                subject: subj.clone(),
                place: pl.clone(),
                identity,
            }))),
            (Mode::DryRun, _) => Ok(Outcome::Applied(json!({}))),
        });

        // Without elicitation capability: refused and nothing deleted.
        let no_elicit = connect(gateway.clone(), Client::default()).await;
        let err = call(&no_elicit, tool_name, args.clone())
            .await
            .expect("tool error");
        assert_eq!(error_code(&err), "confirmation_unavailable", "{tool_name}");

        // With matching elicitation answer: applied once.
        let client = Client::answering(typed(&id_str));
        let connected = connect(gateway.clone(), client).await;
        let ok = call(&connected, tool_name, args).await.expect("call");
        assert_eq!(ok.is_error, Some(false), "{tool_name}: {ok:?}");
    }
}
