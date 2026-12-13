//! Users and key-value settings.

use http::StatusCode;
use liberty_testkit::{TestServer, spawn_server};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::session::{self, BEARER, HOST};

async fn server() -> TestServer {
    spawn_server(session::offline()).await
}

#[tokio::test]
async fn users_me_anonymous_is_401() {
    let response = server().await.get(HOST, "/v2025-02-19/users/me").await;

    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    insta::assert_json_snapshot!(response.json());
}

#[tokio::test]
async fn users_me_returns_the_dev_user_on_both_hosts() {
    let server = server().await;
    let project = server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/users/me?includeUserAttributes=true",
            &[BEARER],
        )
        .await;
    assert_eq!(project.status, StatusCode::OK);
    insta::assert_json_snapshot!(project.json());

    let global = server
        .request("GET", "localhost", "/v2025-02-19/users/me", &[BEARER])
        .await;
    assert_eq!(global.json(), project.json());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn users_by_ids_single_vs_array(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = spawn_server(session::with_database(pool, connect).await).await;
    let one = server
        .request("GET", HOST, "/v2021-06-07/users/u-dev", &[BEARER])
        .await;
    insta::assert_json_snapshot!("users_by_ids_one", one.json());

    let many = server
        .request(
            "GET",
            HOST,
            "/v2021-06-07/users/u-dev,u-other,u-dev",
            &[BEARER],
        )
        .await;
    let many = many.json();
    assert_eq!(many.as_array().map(Vec::len), Some(2), "{many}");
    assert_eq!(many[0], one.json());

    let unknown = server
        .request("GET", HOST, "/v2021-06-07/users/u-other", &[BEARER])
        .await;
    assert_eq!(unknown.json(), json!([]));

    let anonymous = server.get(HOST, "/v2021-06-07/users/u-dev").await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn keyvalue_roundtrip(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = spawn_server(session::with_database(pool, connect).await).await;
    let body = r#"[{"key":"studio.layout","value":{"z":1,"a":[true]}},{"key":"n","value":null}]"#;

    let put = server
        .send(
            "PUT",
            HOST,
            "/v2021-06-07/users/me/keyvalue",
            &[BEARER],
            body,
        )
        .await;
    assert_eq!(put.status, StatusCode::OK, "{:?}", put.body);
    assert_eq!(std::str::from_utf8(&put.body).unwrap(), body);

    let get = server
        .request(
            "GET",
            HOST,
            "/v2021-06-07/users/me/keyvalue/studio.layout,missing,n",
            &[BEARER],
        )
        .await;
    assert_eq!(
        std::str::from_utf8(&get.body).unwrap(),
        r#"[{"key":"studio.layout","value":{"z":1,"a":[true]}},{"key":"missing","value":null},{"key":"n","value":null}]"#
    );

    let anonymous = server
        .send("PUT", HOST, "/v2021-06-07/users/me/keyvalue", &[], body)
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn keyvalue_keys_are_validated_before_the_store() {
    let server = server().await;
    let many = (0..=100)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(",");
    for keys in ["a%00b", "a,,b", many.as_str()] {
        let path = format!("/v2021-06-07/users/me/keyvalue/{keys}");
        let response = server.request("GET", HOST, &path, &[BEARER]).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{keys}");
    }
    let big = format!(r#"[{{"key":"k","value":"{}"}}]"#, "x".repeat(16 * 1024));
    for body in [r#"[{"key":"a\u0000b","value":1}]"#, "[]", big.as_str()] {
        let response = server
            .send(
                "PUT",
                HOST,
                "/v2021-06-07/users/me/keyvalue",
                &[BEARER],
                body,
            )
            .await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{body:.40}");
    }
}

#[tokio::test]
async fn keyvalue_put_counts_pairs_before_anything_else() {
    // 101 pairs of one key: the count is refused, not the repeat.
    let pairs: Vec<_> = (0..=100).map(|_| json!({"key": "a", "value": 1})).collect();
    let response = server()
        .await
        .send(
            "PUT",
            HOST,
            "/v2021-06-07/users/me/keyvalue",
            &[BEARER],
            &json!(pairs).to_string(),
        )
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let description = response.json()["error"]["description"].clone();
    assert!(
        description.as_str().unwrap().contains("settings keys, got"),
        "{description}"
    );
}

#[tokio::test]
async fn keyvalue_put_refuses_a_repeated_key() {
    let body = r#"[{"key":"a","value":1},{"key":"a","value":2}]"#;
    let response = server()
        .await
        .send(
            "PUT",
            HOST,
            "/v2021-06-07/users/me/keyvalue",
            &[BEARER],
            body,
        )
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.json()["error"]["type"], "validationError");
}

#[tokio::test]
async fn only_an_oversized_body_is_truncated() {
    let server = server().await;
    let path = "/v2021-06-07/users/me/keyvalue";
    let max = liberty_core::Limits::DEFAULT.request.max_body_bytes;
    let oversized = format!(r#"[{{"key":"k","value":"{}"}}]"#, "x".repeat(max));
    let response = server.send("PUT", HOST, path, &[BEARER], &oversized).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.json()["error"]["bodyTruncated"], true);

    let broken = server.send("PUT", HOST, path, &[BEARER], "[{").await;
    assert_eq!(broken.status, StatusCode::BAD_REQUEST);
    assert_eq!(broken.json()["error"]["bodyTruncated"], false);
}
