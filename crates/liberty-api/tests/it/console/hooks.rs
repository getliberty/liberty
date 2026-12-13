//! Webhooks from the console: a create plans, then answers its secret once;
//! a private target is a 400 naming the URL field and the rule; the list,
//! an edit and the delivery log read back; a delete waits for the typed id
//! and a stale answer deletes nothing.

use std::sync::Arc;

use http::StatusCode;
use liberty_testkit::key_provider;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::Console;
use crate::control::hooks::support::register;

const SECRET: &str = "console-signing-secret";

/// A `hook.create` write: a public address (no DNS lookup), every dataset.
fn create(patch: &Value) -> Value {
    let mut input = json!({
        "project": "p1", "name": "Deploy", "dataset": "*",
        "url": "https://93.184.215.14/in", "api_version": "v2025-02-19",
        "rule": {"on": ["create", "delete"], "filter": "_type == \"post\""},
    });
    if let (Value::Object(input), Value::Object(patch)) = (&mut input, patch) {
        input.extend(patch.clone());
    }
    json!({"input": input})
}

/// The live hooks of `p1` as `<name> <disabled>`.
async fn stored(console: &Console) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT name || ' ' || is_disabled FROM webhooks
         WHERE project_id = 'p1' AND deleted_at IS NULL ORDER BY created_at",
    )
    .fetch_all(&console.raw)
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn console_hooks_plan_create_once_edit_log_and_delete(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let keys = key_provider();
    let console = Console::signed_in_with(pool, &connect, "administrator", |service| {
        service.with_keys(Arc::clone(&keys))
    })
    .await;
    register(&console.raw, &*keys).await;
    let mut body = create(&json!({"secret": SECRET}));
    body["dryRun"] = json!(true);
    let planned = console.command("hook.create", &body).await;
    assert_eq!(planned.status, StatusCode::OK, "{}", planned.body);
    assert_eq!(planned.body["plan"]["change"]["after"]["hasSecret"], true);
    assert!(!planned.body.to_string().contains(SECRET), "never planned");
    assert_eq!(stored(&console).await, Vec::<String>::new());

    body["dryRun"] = json!(false);
    let made = console.command("hook.create", &body).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    assert_eq!(made.body["result"]["secret"], SECRET, "answered once");
    let id = made.body["result"]["id"].as_str().unwrap().to_owned();
    let listed = console
        .command("hook.list", &json!({"project": "p1"}))
        .await;
    assert_eq!(listed.body["result"][0]["id"], id.as_str());
    assert_eq!(listed.body["result"][0]["hasSecret"], true);
    assert!(!listed.body.to_string().contains(SECRET), "never listed");

    let edit = json!({"input": {"project": "p1", "hook": id, "disabled": true}});
    let edited = console.command("hook.update", &edit).await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
    assert_eq!(edited.body["result"]["disabled"], true);
    for log in ["hook.messages", "hook.attempts"] {
        let read = console
            .command(log, &json!({"project": "p1", "hook": id, "limit": 10}))
            .await;
        assert_eq!(
            (read.status, read.body),
            (StatusCode::OK, json!({"result": []})),
            "{log}"
        );
    }

    let delete = json!({"input": {"project": "p1", "hook": id}});
    let answer = console
        .answer_for("hook.delete", &delete, (&id, "p1"))
        .await;
    let mut stale = delete.clone();
    stale["confirm"] = json!({"subject": id, "identity": "created:1"});
    let refused = console.command("hook.delete", &stale).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert_eq!(refused.body["code"], "confirmationStale");
    assert_eq!(stored(&console).await, ["Deploy true"]);
    let mut answered = delete.clone();
    answered["confirm"] = answer;
    let deleted = console.command("hook.delete", &answered).await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(stored(&console).await, Vec::<String>::new());
    let replay = console.command("hook.delete", &answered).await;
    assert_eq!(
        (replay.status, replay.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
}

#[sqlx::test(migrations = false)]
async fn console_hook_refusals_name_the_rule(pool: PgPoolOptions, connect: PgConnectOptions) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    for url in ["http://127.0.0.1:8080/in", "http://169.254.169.254/latest"] {
        let refused = console
            .command("hook.create", &create(&json!({"url": url})))
            .await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{url}");
        assert_eq!(refused.body["code"], "invalid");
        assert_eq!(refused.body["field"], "url");
        let message = refused.body["message"].as_str().unwrap();
        assert!(message.contains("Hostname not allowed"), "{message}");
        assert!(!message.contains("127.0.0.1"), "never the value: {message}");
    }
    let signed = console
        .command("hook.create", &create(&json!({"secret": SECRET})))
        .await;
    assert_eq!(signed.status, StatusCode::BAD_REQUEST);
    assert_eq!(signed.body["code"], "invalid");
    let message = signed.body["message"].as_str().unwrap();
    assert!(message.contains("LIBERTY_KEY_FILE"), "{message}");

    let made = console.command("hook.create", &create(&json!({}))).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    assert_eq!(made.body["result"]["secret"], Value::Null, "unsigned");
    let taken = console
        .command("hook.create", &create(&json!({"name": "deploy"})))
        .await;
    assert_eq!(taken.status, StatusCode::CONFLICT);
    assert_eq!(taken.body["code"], "conflict");
    let mut foreign = create(&json!({"name": "Other"}));
    foreign["input"]["project"] = json!("elsewhere");
    let hidden = console.command("hook.create", &foreign).await;
    assert_eq!(
        (hidden.status, hidden.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
    assert_eq!(stored(&console).await, ["Deploy false"]);
}
