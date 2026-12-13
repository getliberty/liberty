//! Project-level writes need the administrator's project permission, over
//! real project tokens: a viewer or editor is 403 and changes nothing, an
//! administrator succeeds. Human review: auth.

use http::StatusCode;
use liberty_testkit::TestServer;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{HOST, issue, store, token_server};

async fn put(server: &TestServer, path: &str, token: &str, body: &str) -> (StatusCode, Value) {
    let header = format!("Bearer {token}");
    let response = server
        .send("PUT", HOST, path, &[("authorization", &header)], body)
        .await;
    let json = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
    (response.status, json)
}

async fn datasets(server: &TestServer, token: &str) -> Vec<Value> {
    let header = format!("Bearer {token}");
    let response = server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/datasets",
            &[("authorization", &header)],
        )
        .await;
    assert_eq!(response.status, StatusCode::OK);
    let mut names: Vec<Value> = response
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|dataset| dataset["name"].clone())
        .collect();
    names.sort_by_key(ToString::to_string);
    names
}

#[sqlx::test]
async fn viewer_and_editor_cannot_create_datasets(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let viewer = issue(&store, "p1", "viewer").await;
    let editor = issue(&store, "p1", "editor").await;
    let server = token_server(store).await;
    for token in [&viewer, &editor] {
        let body = r#"{"aclMode":"private"}"#;
        let (status, answer) = put(&server, "/v2025-02-19/datasets/d2", token, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    }
    assert_eq!(datasets(&server, &admin).await, [json!("d1")]);
    let (status, answer) = put(&server, "/v2025-02-19/datasets/d2", &admin, "{}").await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    assert_eq!(datasets(&server, &admin).await, [json!("d1"), json!("d2")]);
}

#[sqlx::test]
async fn viewer_and_editor_cannot_delete_datasets(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let viewer = issue(&store, "p1", "viewer").await;
    let editor = issue(&store, "p1", "editor").await;
    let server = token_server(store).await;
    for token in [&viewer, &editor] {
        let header = format!("Bearer {token}");
        for path in ["/v2025-02-19/datasets/d1", "/v2025-02-19/datasets/missing"] {
            let response = server
                .request("DELETE", HOST, path, &[("authorization", &header)])
                .await;
            assert_eq!(response.status, StatusCode::FORBIDDEN, "{path}");
        }
    }
    let header = format!("Bearer {admin}");
    let deleted = server
        .request(
            "DELETE",
            HOST,
            "/v2025-02-19/datasets/d1",
            &[("authorization", &header)],
        )
        .await;
    assert_eq!(deleted.status, StatusCode::OK, "{:?}", deleted.body);
    assert_eq!(deleted.json(), json!({"deleted": true}));
}

#[sqlx::test]
async fn viewer_and_editor_cannot_edit_embeddings_settings(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let viewer = issue(&store, "p1", "viewer").await;
    let editor = issue(&store, "p1", "editor").await;
    let server = token_server(store).await;
    let path = "/v2025-02-19/datasets/d1/settings/embeddings";
    let body = r#"{"enabled":false}"#;
    for token in [&viewer, &editor] {
        let (status, answer) = put(&server, path, token, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    }
    let (status, answer) = put(&server, path, &admin, body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}
