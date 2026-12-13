//! Dataset writes from the console: a dry run plans, a delete waits for the
//! typed name and goes stale when the name is made again, and refusals map
//! to the console's statuses.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::Console;

fn dataset(name: &str) -> Value {
    json!({"input": {"project": "p1", "dataset": name}})
}

/// The live datasets of `p1`, as `<name> <aclMode>`.
async fn stored(console: &Console) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT name || ' ' || acl_mode FROM datasets
         WHERE project_id = 'p1' AND deleted_at IS NULL ORDER BY name",
    )
    .fetch_all(&console.raw)
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn console_dataset_create_and_edit_plan_then_apply(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let mut body = dataset("staging");
    body["input"]["acl_mode"] = json!("private");
    body["dryRun"] = json!(true);
    let planned = console.command("dataset.create", &body).await;
    assert_eq!(planned.status, StatusCode::OK, "{}", planned.body);
    assert_eq!(planned.body["plan"]["command"], "dataset.create");
    assert_eq!(
        planned.body["plan"]["change"]["after"],
        json!({"dataset": "staging", "aclMode": "private"})
    );
    assert_eq!(
        stored(&console).await,
        ["d1 public"],
        "a plan writes nothing"
    );
    body["dryRun"] = json!(false);
    let made = console.command("dataset.create", &body).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    assert_eq!(
        made.body,
        json!({"result": {"name": "staging", "aclMode": "private"}})
    );

    let mut edit = dataset("staging");
    edit["input"]["description"] = json!("QA");
    let edited = console.command("dataset.edit", &edit).await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
    assert_eq!(
        edited.body["result"],
        json!({"name": "staging", "aclMode": "private", "description": "QA"}),
        "an absent visibility is kept"
    );
    assert_eq!(stored(&console).await, ["d1 public", "staging private"]);
}

#[sqlx::test(migrations = false)]
async fn console_dataset_delete_runs_after_the_typed_name_and_goes_stale(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let answer = console
        .answer_for("dataset.delete", &dataset("d1"), ("d1", "p1/d1"))
        .await;
    // The dataset is deleted and made again under its name meanwhile.
    sqlx::query("UPDATE datasets SET created_at = created_at + interval '1 second'")
        .execute(&console.raw)
        .await
        .unwrap();
    let mut answered = dataset("d1");
    answered["confirm"] = answer;
    let stale = console.command("dataset.delete", &answered).await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert_eq!(stale.body["code"], "confirmationStale");
    assert_eq!(stored(&console).await, ["d1 public"]);

    answered["confirm"] = console
        .answer_for("dataset.delete", &dataset("d1"), ("d1", "p1/d1"))
        .await;
    let deleted = console.command("dataset.delete", &answered).await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(deleted.body, json!({"result": "deleted"}));
    assert_eq!(stored(&console).await, Vec::<String>::new());
    let replay = console.command("dataset.delete", &answered).await;
    assert_eq!(
        (replay.status, replay.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
}

#[sqlx::test(migrations = false)]
async fn console_dataset_refusals_map_to_statuses(pool: PgPoolOptions, connect: PgConnectOptions) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let taken = console.command("dataset.create", &dataset("d1")).await;
    assert_eq!(taken.status, StatusCode::CONFLICT);
    assert_eq!(taken.body["code"], "conflict");
    let invalid = console
        .command("dataset.create", &dataset("Not A Name"))
        .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    let mut foreign = dataset("x");
    foreign["input"]["project"] = json!("elsewhere");
    let hidden = console.command("dataset.create", &foreign).await;
    assert_eq!(
        (hidden.status, hidden.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
    let missing = console.command("dataset.delete", &dataset("nosuch")).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "asks about no row");
    assert_eq!(stored(&console).await, ["d1 public"]);
}

#[sqlx::test(migrations = false)]
async fn console_dataset_writes_need_the_project_grant(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // An instance administrator who only views p1 holds no dataset grant.
    let console = Console::signed_in(pool, &connect, "viewer").await;
    for (name, body) in [
        ("dataset.create", dataset("staging")),
        ("dataset.delete", dataset("d1")),
    ] {
        let denied = console.command(name, &body).await;
        assert_eq!(
            (denied.status, denied.body),
            (StatusCode::NOT_FOUND, Value::Null),
            "{name}"
        );
    }
    assert_eq!(stored(&console).await, ["d1 public"]);
}
