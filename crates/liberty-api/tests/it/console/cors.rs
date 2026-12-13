//! CORS origin writes from the console: a dry run plans, a delete waits for
//! the typed id and a stale answer deletes nothing, and refusals map to the
//! console's statuses.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::Console;

fn add(origin: &str, allow_credentials: bool) -> Value {
    json!({"input": {"project": "p1", "origin": origin, "allow_credentials": allow_credentials}})
}

fn delete(id: &Value) -> Value {
    json!({"input": {"project": "p1", "id": id}})
}

/// The origins of `p1`.
async fn stored(console: &Console) -> Vec<String> {
    sqlx::query_scalar("SELECT origin FROM cors_origins WHERE project_id = 'p1' ORDER BY cors_id")
        .fetch_all(&console.raw)
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn console_cors_add_plans_then_deletes_after_the_typed_id(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let mut body = add("https://Studio.Example:443/", true);
    body["dryRun"] = json!(true);
    let planned = console.command("cors.add", &body).await;
    assert_eq!(planned.status, StatusCode::OK, "{}", planned.body);
    assert_eq!(
        planned.body["plan"]["change"]["after"],
        json!({"origin": "https://studio.example", "allowCredentials": true})
    );
    assert_eq!(stored(&console).await, Vec::<String>::new());
    body["dryRun"] = json!(false);
    let made = console.command("cors.add", &body).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    let origin = &made.body["result"];
    assert_eq!(origin["origin"], "https://studio.example");
    assert_eq!(origin["allowCredentials"], true);
    let id = origin["id"].clone();
    let listed = console
        .command("cors.list", &json!({"project": "p1"}))
        .await;
    assert_eq!(listed.body["result"][0]["id"], id);

    let subject = id.to_string();
    let answer = console
        .answer_for("cors.delete", &delete(&id), (&subject, "p1"))
        .await;
    let mut stale = delete(&id);
    stale["confirm"] = json!({"subject": subject, "identity": "key:999999"});
    let refused = console.command("cors.delete", &stale).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert_eq!(refused.body["code"], "confirmationStale");
    assert_eq!(stored(&console).await, ["https://studio.example"]);

    let mut answered = delete(&id);
    answered["confirm"] = answer;
    let deleted = console.command("cors.delete", &answered).await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(stored(&console).await, Vec::<String>::new());
    let replay = console.command("cors.delete", &answered).await;
    assert_eq!(
        (replay.status, replay.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
}

#[sqlx::test(migrations = false)]
async fn console_cors_refusals_map_to_statuses(pool: PgPoolOptions, connect: PgConnectOptions) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let made = console
        .command("cors.add", &add("https://a.test", false))
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    let listed = console
        .command("cors.add", &add("https://A.test/", true))
        .await;
    assert_eq!(listed.status, StatusCode::CONFLICT);
    assert_eq!(listed.body["code"], "conflict");
    assert!(
        listed.body["message"]
            .as_str()
            .unwrap()
            .contains("Duplicate origin")
    );
    for invalid in [add("https://a.test/path", false), add("*", true)] {
        let refused = console.command("cors.add", &invalid).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{invalid}");
    }
    let mut foreign = add("https://b.test", false);
    foreign["input"]["project"] = json!("elsewhere");
    let hidden = console.command("cors.add", &foreign).await;
    assert_eq!(
        (hidden.status, hidden.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
    assert_eq!(stored(&console).await, ["https://a.test"]);
}
