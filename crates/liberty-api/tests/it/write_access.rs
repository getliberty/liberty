//! Who may write and read history, by role, over real project tokens:
//! anonymous writes are 401, a viewer's 403 (`insufficientPermissionsError`)
//! on both write endpoints, an editor writes every id class. Every refused
//! write leaves the dataset unchanged. Human review: auth.

use http::StatusCode;
use liberty_testkit::TestServer;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{HOST, issue, store, token_server};

const MUTATE: &str = "/v2025-02-19/data/mutate/d1?returnIds=true";
const ACTIONS: &str = "/v2025-02-19/data/actions/d1";

async fn post(server: &TestServer, path: &str, token: Option<&str>, body: &Value) -> TestAnswer {
    let header = token.map(|token| format!("Bearer {token}"));
    let headers: Vec<(&str, &str)> = header
        .iter()
        .map(|value| ("authorization", value.as_str()))
        .collect();
    let response = server
        .send("POST", HOST, path, &headers, &body.to_string())
        .await;
    TestAnswer {
        status: response.status,
        body: serde_json::from_slice(&response.body).unwrap_or(Value::Null),
    }
}

struct TestAnswer {
    status: StatusCode,
    body: Value,
}

fn create(id: &str) -> Value {
    json!({"mutations": [{"create": {"_id": id, "_type": "t"}}]})
}

fn create_draft_action() -> Value {
    json!({"actions": [{"actionType": "sanity.action.document.create", "publishedId": "a",
        "attributes": {"_id": "drafts.a", "_type": "t"}, "ifExists": "fail"}]})
}

async fn count(server: &TestServer, token: &str) -> Value {
    let header = format!("Bearer {token}");
    let response = server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/data/query/d1?query=count(*)&perspective=raw",
            &[("authorization", &header)],
        )
        .await;
    response.json()["result"].clone()
}

#[sqlx::test]
async fn anonymous_write_is_401(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let server = token_server(store).await;
    for (path, body) in [(MUTATE, create("a")), (ACTIONS, create_draft_action())] {
        let answer = post(&server, path, None, &body).await;
        assert_eq!(
            answer.status,
            StatusCode::UNAUTHORIZED,
            "{path}: {}",
            answer.body
        );
    }
    assert_eq!(count(&server, &admin).await, json!(0));
}

#[sqlx::test]
async fn viewer_cannot_create_or_update(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[r#"{"_id":"a","_type":"t","n":1}"#]).await;
    let viewer = issue(&store, "p1", "viewer").await;
    let server = token_server(store).await;
    let patch = json!({"mutations": [{"patch": {"id": "a", "set": {"n": 2}}}]});
    for (path, body) in [
        (MUTATE, create("b")),
        (MUTATE, patch),
        (ACTIONS, create_draft_action()),
    ] {
        let answer = post(&server, path, Some(&viewer), &body).await;
        assert_eq!(
            answer.status,
            StatusCode::FORBIDDEN,
            "{path}: {}",
            answer.body
        );
        assert_eq!(
            answer.body["error"]["items"][0]["error"]["type"],
            json!("insufficientPermissionsError"),
            "{}",
            answer.body
        );
    }
    // A viewer still reads, and reads history.
    assert_eq!(count(&server, &viewer).await, json!(1));
    let history = server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/data/history/d1/transactions/a?excludeContent=true",
            &[("authorization", &format!("Bearer {viewer}"))],
        )
        .await;
    assert_eq!(history.status, StatusCode::OK, "{}", history.json());
}

#[sqlx::test]
async fn editor_can_write_every_id_class(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let editor = issue(&store, "p1", "editor").await;
    let server = token_server(store).await;
    for id in ["a", "drafts.b", "versions.r1.c"] {
        let answer = post(&server, MUTATE, Some(&editor), &create(id)).await;
        assert_eq!(answer.status, StatusCode::OK, "{id}: {}", answer.body);
    }
    let answer = post(&server, ACTIONS, Some(&editor), &create_draft_action()).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    assert_eq!(count(&server, &editor).await, json!(4));
}
