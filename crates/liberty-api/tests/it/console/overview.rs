//! The project overview through the console session: an administrator
//! reads every section, a viewer only those its role may list, and the
//! read is a plain POST that needs no confirmation.

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::Console;

#[sqlx::test(migrations = false)]
async fn console_overview_answers_the_sections_your_role_lists(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let read = console
        .command("project.overview", &json!({"project": "p1"}))
        .await;
    assert_eq!(read.status, StatusCode::OK, "{}", read.body);
    let overview = &read.body["result"];
    let datasets = overview["datasets"].as_array().expect("datasets");
    let names: Vec<_> = datasets.iter().map(|d| d["name"].as_str()).collect();
    let listed = console
        .command("dataset.list", &json!({"project": "p1"}))
        .await;
    let listed: Vec<_> = listed.body["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str())
        .collect();
    assert_eq!(names, listed);
    assert_eq!(
        datasets[0]["documents"],
        json!({"value": 0, "capped": false})
    );
    assert_eq!(overview["members"]["direct"], 1, "the operator");
    assert_eq!(overview["tokens"], 0);
    assert_eq!(overview["webhooks"]["windowSeconds"], 86_400);
}

#[sqlx::test(migrations = false)]
async fn console_overview_leaves_out_what_a_viewer_cannot_list(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "viewer").await;
    let read = console
        .command("project.overview", &json!({"project": "p1"}))
        .await;
    assert_eq!(read.status, StatusCode::OK, "{}", read.body);
    let overview = read.body["result"].as_object().unwrap();
    assert!(overview.contains_key("datasets") && overview.contains_key("members"));
    assert!(!overview.contains_key("tokens") && !overview.contains_key("webhooks"));
}
