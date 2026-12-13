//! What the webhooks API refuses: private targets (the SSRF guard), a
//! taken name, another project's or a missing hook, a role without the
//! webhooks grant, a transaction hook, and a secret on an instance without
//! a key file.

use http::StatusCode;
use liberty_store::NewProject;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{HOOKS, Keys, call, create_body, server};
use crate::data::lake::{issue, store};

/// The refusal's description (a validation error's body).
fn message(answer: &liberty_testkit::TestResponse) -> String {
    let body = answer.json();
    match body["error"]["description"].as_str() {
        Some(description) => description.to_owned(),
        None => body.to_string(),
    }
}

#[sqlx::test]
async fn private_targets_and_bad_settings_are_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let server = server(store, Keys::None).await;
    for url in [
        "http://127.0.0.1:8080/",
        "http://169.254.169.254/latest/meta-data",
        "http://10.0.0.1/",
        "http://[::1]/",
    ] {
        let mut body = create_body("Internal");
        body["url"] = json!(url);
        let refused = call(&server, "POST", HOOKS, &admin, &body).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{url}");
        assert!(
            message(&refused).contains("Hostname not allowed"),
            "{url}: {:?}",
            refused.body
        );
    }
    let mut transaction = create_body("Tx");
    transaction["type"] = json!("transaction");
    let refused = call(&server, "POST", HOOKS, &admin, &transaction).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    let mut signed = create_body("Signed");
    signed["secret"] = json!("s3cret");
    let refused = call(&server, "POST", HOOKS, &admin, &signed).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(
        message(&refused).contains("LIBERTY_KEY_FILE"),
        "{:?}",
        refused.body
    );
    assert!(!String::from_utf8_lossy(&refused.body).contains("s3cret"));
    let listed = call(&server, "GET", HOOKS, &admin, &Value::Null).await;
    assert_eq!(listed.json(), json!([]), "nothing stored");
}

#[sqlx::test]
async fn names_tenants_and_roles(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let other = NewProject::in_default_organization("p2".parse().unwrap(), "P2".to_owned());
    store.catalog().upsert_project(&other).await.unwrap();
    let admin = issue(&store, "p1", "administrator").await;
    let theirs = issue(&store, "p2", "administrator").await;
    let viewer = issue(&store, "p1", "viewer").await;
    let server = server(store, Keys::None).await;
    let made = call(&server, "POST", HOOKS, &admin, &create_body("Deploy")).await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.json()["id"].as_str().unwrap().to_owned();

    let again = call(&server, "POST", HOOKS, &admin, &create_body("DEPLOY")).await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{:?}", again.body);

    let item = format!("{HOOKS}/{id}");
    let foreign = format!("/v2025-08-04/hooks/projects/p2/{id}");
    for (token, method, path) in [
        (&theirs, "GET", item.as_str()),
        (&theirs, "DELETE", item.as_str()),
        (&theirs, "GET", HOOKS),
        (&viewer, "GET", HOOKS),
        (&viewer, "DELETE", item.as_str()),
        (&admin, "GET", foreign.as_str()),
        (&admin, "GET", "/v2025-08-04/hooks/projects/p1/missing"),
        (&admin, "DELETE", "/v2025-08-04/hooks/projects/p1/missing"),
        (
            &admin,
            "GET",
            "/v2025-08-04/hooks/projects/p1/not%20an%20id",
        ),
    ] {
        let answer = call(&server, method, path, token, &Value::Null).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{method} {path}");
    }
    let listed = call(&server, "GET", HOOKS, &admin, &Value::Null).await;
    assert_eq!(
        listed.json().as_array().map(Vec::len),
        Some(1),
        "nothing deleted"
    );
}
