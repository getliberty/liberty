//! The delivery log routes `sanity hooks logs` and `hooks attempt` read:
//! a hook that has fired nothing has an empty log; a hook or an attempt
//! that is not the project's is a 404; a page outside its bounds is a 400.
//! The delivery worker's own tests (`liberty-server`) fill the log.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{HOOKS, Keys, call, create_body, server};
use crate::data::lake::{issue, store};

#[sqlx::test]
async fn an_unfired_hook_has_an_empty_log(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let server = server(store, Keys::None).await;
    let created = call(&server, "POST", HOOKS, &admin, &create_body("Logs")).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.json()["id"].as_str().unwrap().to_owned();
    for path in [
        format!("{id}/messages"),
        format!("{id}/attempts"),
        format!("{id}/attempts?state=failure&offset=0&limit=100"),
        format!("{id}/messages/m1/attempts"),
    ] {
        let path = format!("{HOOKS}/{path}");
        let answer = call(&server, "GET", &path, &admin, &Value::Null).await;
        assert_eq!(answer.status, StatusCode::OK, "{path}: {:?}", answer.body);
        assert_eq!(answer.json(), json!([]), "{path}");
    }
}

#[sqlx::test]
async fn missing_hooks_and_attempts_are_not_found(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let server = server(store, Keys::None).await;
    let unknown = "0190c2a5-6f4e-7c3a-9d2b-1e5f8a7b6c4d";
    for path in [
        format!("{unknown}/messages"),
        format!("{unknown}/attempts"),
        format!("attempts/{unknown}"),
    ] {
        let path = format!("{HOOKS}/{path}");
        let answer = call(&server, "GET", &path, &admin, &Value::Null).await;
        assert_eq!(
            answer.status,
            StatusCode::NOT_FOUND,
            "{path}: {:?}",
            answer.body
        );
    }
}

#[sqlx::test]
async fn a_page_outside_its_bounds_is_refused(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let server = server(store, Keys::None).await;
    let created = call(&server, "POST", HOOKS, &admin, &create_body("Pages")).await;
    let id = created.json()["id"].as_str().unwrap().to_owned();
    for query in [
        "limit=0",
        "limit=101",
        "limit=many",
        "state=queued",
        "cursor=x",
    ] {
        let path = format!("{HOOKS}/{id}/attempts?{query}");
        let answer = call(&server, "GET", &path, &admin, &Value::Null).await;
        assert_eq!(
            answer.status,
            StatusCode::BAD_REQUEST,
            "{query}: {:?}",
            answer.body
        );
    }
}
