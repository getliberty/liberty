//! `PATCH /datasets/{name}` (`client.datasets.edit`), and the audit trail
//! of Sanity's dataset writes: each runs its management command
//! (`dataset.create`, `dataset.edit`, `dataset.delete`) through the
//! pipeline, which records it (human review: auth, audit).

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::server;
use crate::control::session::{BEARER, HOST};
use crate::data::lake;

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn patch_dataset_changes_only_what_it_names(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    let path = "/v2025-02-19/datasets/d1";
    let described = server
        .send("PATCH", HOST, path, &[BEARER], r#"{"description":"Docs"}"#)
        .await;
    assert_eq!(described.status, StatusCode::OK, "{:?}", described.body);
    assert_eq!(
        described.json(),
        json!({"datasetName": "d1", "aclMode": "public", "description": "Docs"})
    );
    let private = server
        .send(
            "PATCH",
            "localhost",
            "/v2025-02-19/projects/p1/datasets/d1",
            &[BEARER],
            r#"{"aclMode":"private"}"#,
        )
        .await;
    assert_eq!(
        private.json(),
        json!({"datasetName": "d1", "aclMode": "private", "description": "Docs"})
    );
    let cleared = server
        .send("PATCH", HOST, path, &[BEARER], r#"{"description":null}"#)
        .await;
    assert_eq!(
        cleared.json(),
        json!({"datasetName": "d1", "aclMode": "private", "description": null})
    );
    let listed = server
        .request("GET", HOST, "/v2025-02-19/datasets", &[BEARER])
        .await;
    assert_eq!(listed.json()[0]["aclMode"], json!("private"));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn patch_dataset_refuses_what_it_cannot_change(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    let missing = server
        .send(
            "PATCH",
            HOST,
            "/v2025-02-19/datasets/nope",
            &[BEARER],
            r#"{"aclMode":"private"}"#,
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{:?}", missing.body);
    for body in [r#"{"aclMode":"custom"}"#, r#"{"tags":[]}"#, "{}"] {
        let refused = server
            .send("PATCH", HOST, "/v2025-02-19/datasets/d1", &[BEARER], body)
            .await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{body}");
    }
}

/// Every HTTP dataset write leaves one audit row naming its command, the
/// caller and the HTTP front end. A caller the route refuses (403, as it
/// always answered) never reaches the pipeline, so leaves none.
#[sqlx::test]
async fn http_dataset_writes_are_audited(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = lake::store(pool, &connect, &[]).await;
    let admin = lake::issue(&store, "p1", "administrator").await;
    let editor = lake::issue(&store, "p1", "editor").await;
    let server = lake::token_server(store).await;
    let bearer = |token: &str| format!("Bearer {token}");
    let (admin, editor) = (bearer(&admin), bearer(&editor));
    let calls = [
        (
            "PUT",
            r#"{"aclMode":"private"}"#,
            &admin,
            StatusCode::CREATED,
        ),
        ("PATCH", r#"{"description":"Docs"}"#, &admin, StatusCode::OK),
        ("DELETE", "", &editor, StatusCode::FORBIDDEN),
        ("DELETE", "", &admin, StatusCode::OK),
    ];
    for (method, body, token, want) in calls {
        let headers = [("authorization", token.as_str())];
        let answer = server
            .send(
                method,
                lake::HOST,
                "/v2025-02-19/datasets/d2",
                &headers,
                body,
            )
            .await;
        assert_eq!(answer.status, want, "{method}: {:?}", answer.body);
    }
    let raw = PgPoolOptions::new().connect_with(connect).await.unwrap();
    let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT command, project_id || ' ' || target, actor_kind, front_end, outcome
         FROM audit_events ORDER BY event_id",
    )
    .fetch_all(&raw)
    .await
    .unwrap();
    let row = |command: &str, outcome: &str| {
        (
            command.to_owned(),
            "p1 d2".to_owned(),
            "robot".to_owned(),
            "http".to_owned(),
            outcome.to_owned(),
        )
    };
    assert_eq!(
        rows,
        [
            row("dataset.create", "applied"),
            row("dataset.edit", "applied"),
            row("dataset.delete", "applied"),
        ]
    );
}
