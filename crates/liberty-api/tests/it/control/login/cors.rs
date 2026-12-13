//! Project CORS origins over HTTP, as `sanity cors add|list|delete` calls
//! them (`shapes`), and how the CORS layer follows the stored origins on
//! this node and on another node sharing the database (`live`), and which
//! stored origins admit the Studio login redirect (`login`).

mod live;
mod login;
mod shapes;

use http::StatusCode;
use liberty_testkit::TestResponse;
use serde_json::{Value, json};

use super::harness::{ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, LoginFixture};
use crate::control::session::PROJECT;

/// The CLI's CORS path on the global host (`services/cors.ts`).
const ORIGINS: &str = "/v2025-08-14/projects/p1/cors";

/// A logged-in user with `role` on `p1`, and its `authorization` header.
async fn caller(fx: &LoginFixture, role: &str) -> String {
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member(PROJECT, ALICE_ID, role).await;
    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    format!("Bearer {token}")
}

/// `POST`s `{origin, allowCredentials}` as the CLI does.
async fn add(fx: &LoginFixture, bearer: &str, origin: &str, credentials: bool) -> TestResponse {
    let body = json!({"allowCredentials": credentials, "origin": origin}).to_string();
    let headers = [
        ("authorization", bearer),
        ("content-type", "application/json"),
    ];
    fx.server
        .send("POST", "localhost", ORIGINS, &headers, &body)
        .await
}

/// The id of a created origin, after checking the answer is a 201.
fn created_id(response: &TestResponse) -> i64 {
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    let id = response.json()["id"].clone();
    id.as_i64()
        .unwrap_or_else(|| panic!("a numeric id: {id:?}"))
}

/// The answer of `GET …/cors`.
async fn listed(fx: &LoginFixture, bearer: &str) -> Value {
    let reply = fx
        .server
        .request("GET", "localhost", ORIGINS, &[("authorization", bearer)])
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    reply.json()
}
