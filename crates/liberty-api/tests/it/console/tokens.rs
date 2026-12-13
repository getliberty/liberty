//! API token writes from the console: a dry run plans without a token, the
//! one answer that applies carries the token once, a delete waits for the
//! typed id and goes stale for another robot under it, and refusals stay an
//! empty 404.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::Console;

fn create(role: &str) -> Value {
    json!({"input": {"project": "p1", "label": "Deploy preview", "roles": [role]}})
}

fn delete(robot: &str) -> Value {
    json!({"input": {"project": "p1", "robot": robot}})
}

/// The robots of `p1`, as `<label> <role>`.
async fn stored(console: &Console) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT r.label || ' ' || array_to_string(m.role_names, ',') FROM robots r
         JOIN robot_memberships m USING (robot_id) WHERE m.resource_id = 'p1' ORDER BY 1",
    )
    .fetch_all(&console.raw)
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn console_token_create_answers_the_token_once(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let mut body = create("editor");
    body["dryRun"] = json!(true);
    let planned = console.command("token.create", &body).await;
    assert_eq!(planned.status, StatusCode::OK, "{}", planned.body);
    assert_eq!(
        planned.body["plan"]["change"]["after"]["roles"],
        json!(["editor"])
    );
    assert!(
        !planned.body.to_string().contains("Deploy"),
        "ids and roles only"
    );
    assert_eq!(stored(&console).await, Vec::<String>::new());
    body["dryRun"] = json!(false);
    let made = console.command("token.create", &body).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    let token = made.body["result"]["token"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 64, "answered once, here");
    assert_eq!(stored(&console).await, ["Deploy preview editor"]);
    let listed = console
        .command("token.list", &json!({"project": "p1"}))
        .await;
    assert_eq!(listed.body["result"][0]["label"], "Deploy preview");
    assert!(!listed.body.to_string().contains(&token), "never listed");
    let roles = console
        .command("role.list", &json!({"project": "p1"}))
        .await;
    let robots: Vec<&str> = roles.body["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|role| role["appliesToRobots"] == true)
        .map(|role| role["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        robots,
        ["administrator", "editor", "viewer"],
        "the form's hint"
    );
}

#[sqlx::test(migrations = false)]
async fn console_token_delete_runs_after_the_typed_id_and_goes_stale(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let made = console.command("token.create", &create("viewer")).await;
    let id = made.body["result"]["id"].as_str().unwrap().to_owned();
    let answer = console
        .answer_for("token.delete", &delete(&id), (&id, "p1"))
        .await;
    // Another robot under the same id, as if deleted and made again.
    sqlx::query("UPDATE robots SET created_at = created_at + interval '1 second'")
        .execute(&console.raw)
        .await
        .unwrap();
    let mut answered = delete(&id);
    answered["confirm"] = answer;
    let stale = console.command("token.delete", &answered).await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert_eq!(stale.body["code"], "confirmationStale");
    assert_eq!(stored(&console).await, ["Deploy preview viewer"]);

    answered["confirm"] = console
        .answer_for("token.delete", &delete(&id), (&id, "p1"))
        .await;
    let deleted = console.command("token.delete", &answered).await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(stored(&console).await, Vec::<String>::new());
    let replay = console.command("token.delete", &answered).await;
    assert_eq!(
        (replay.status, replay.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
}

#[sqlx::test(migrations = false)]
async fn console_token_refusals_map_to_statuses(pool: PgPoolOptions, connect: PgConnectOptions) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let developer = console.command("token.create", &create("developer")).await;
    assert_eq!(developer.status, StatusCode::BAD_REQUEST, "no token role");
    let mut foreign = create("viewer");
    foreign["input"]["project"] = json!("elsewhere");
    let hidden = console.command("token.create", &foreign).await;
    assert_eq!(
        (hidden.status, hidden.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
    let missing = console.command("token.delete", &delete("nosuch")).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(stored(&console).await, Vec::<String>::new());
}

#[sqlx::test(migrations = false)]
async fn console_token_writes_need_the_project_grant(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // An instance administrator who only views p1 holds no token grant.
    let console = Console::signed_in(pool, &connect, "viewer").await;
    let denied = console.command("token.create", &create("viewer")).await;
    assert_eq!(
        (denied.status, denied.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
    assert_eq!(stored(&console).await, Vec::<String>::new());
}
