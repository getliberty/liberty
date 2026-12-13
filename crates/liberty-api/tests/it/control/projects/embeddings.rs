//! Dataset embeddings settings (`GET|PUT .../settings/embeddings`, oracle
//! fixture `embeddings-settings`; Plan-Task: CS3).

use http::StatusCode;
use liberty_core::Limits;
use liberty_testkit::TestServer;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::server;
use crate::control::session::{BEARER, HOST, OTHER_HOST};

async fn assert_embeddings_lifecycle(server: &TestServer, host: &str, path: &str) {
    let disabled = json!({"enabled": false, "status": "disabled"});
    let read = server.request("GET", host, path, &[BEARER]).await;
    assert_eq!(read.status, StatusCode::OK, "{path}: {:?}", read.body);
    assert_eq!(read.json(), disabled, "{path}");

    let put_disabled = server
        .send(
            "PUT",
            host,
            path,
            &[BEARER],
            r#"{"enabled":false,"projection":"{title}"}"#,
        )
        .await;
    assert_eq!(put_disabled.status, StatusCode::OK, "{path}");
    assert_eq!(put_disabled.json(), json!({}), "{path}");
    assert_eq!(
        server.request("GET", host, path, &[BEARER]).await.json(),
        disabled
    );

    let enable = server
        .send(
            "PUT",
            host,
            path,
            &[BEARER],
            r#"{"enabled":true,"projection":"myProjection"}"#,
        )
        .await;
    assert_eq!(enable.status, StatusCode::ACCEPTED, "{path}");
    assert_eq!(enable.json(), json!({}), "{path}");
    assert_eq!(
        server.request("GET", host, path, &[BEARER]).await.json(),
        json!({"enabled": true, "projection": "myProjection", "status": "updating"})
    );

    let second = server
        .send(
            "PUT",
            host,
            path,
            &[BEARER],
            r#"{"enabled":true,"projection":"{title}"}"#,
        )
        .await;
    assert_eq!(second.status, StatusCode::ACCEPTED, "{path}");
    assert_eq!(
        server.request("GET", host, path, &[BEARER]).await.json(),
        json!({"enabled": true, "projection": "{title}", "status": "updating"})
    );

    let reset = server
        .send("PUT", host, path, &[BEARER], r#"{"enabled":false}"#)
        .await;
    assert_eq!(reset.status, StatusCode::OK, "{path}");
    assert_eq!(
        server.request("GET", host, path, &[BEARER]).await.json(),
        disabled
    );
    assert_eq!(
        server.get(host, path).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn embeddings_settings_follow_hosted_lifecycle(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    for (host, path) in [
        (HOST, "/v1/datasets/d1/settings/embeddings"),
        (
            "localhost",
            "/v1/projects/p1/datasets/d1/settings/embeddings",
        ),
    ] {
        assert_embeddings_lifecycle(&server, host, path).await;
    }
    let unknown = server
        .request(
            "GET",
            HOST,
            "/v1/datasets/nope/settings/embeddings",
            &[BEARER],
        )
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let foreign = server
        .request(
            "GET",
            OTHER_HOST,
            "/v1/projects/p1/datasets/d1/settings/embeddings",
            &[BEARER],
        )
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);

    // Oversized projection (> settings.max_value_bytes) is rejected with 400 validationError.
    let big = "x".repeat(Limits::DEFAULT.settings.max_value_bytes + 1);
    let body = json!({"enabled": true, "projection": big}).to_string();
    let too_big = server
        .send(
            "PUT",
            HOST,
            "/v1/datasets/d1/settings/embeddings",
            &[BEARER],
            &body,
        )
        .await;
    assert_eq!(too_big.status, StatusCode::BAD_REQUEST);
    assert_eq!(too_big.json()["error"]["type"], json!("validationError"));

    // PUT on a missing or tombstoned dataset answers 404.
    let put_missing = server
        .send(
            "PUT",
            HOST,
            "/v1/datasets/nope/settings/embeddings",
            &[BEARER],
            r#"{"enabled":true}"#,
        )
        .await;
    assert_eq!(put_missing.status, StatusCode::NOT_FOUND);
    assert_eq!(
        server
            .request("DELETE", HOST, "/v1/datasets/d1", &[BEARER])
            .await
            .status,
        StatusCode::OK
    );
    let put_tombstoned = server
        .send(
            "PUT",
            HOST,
            "/v1/datasets/d1/settings/embeddings",
            &[BEARER],
            r#"{"enabled":true}"#,
        )
        .await;
    assert_eq!(put_tombstoned.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn put_dataset_with_embeddings_creates_and_stores_settings(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    let created = server
        .send(
            "PUT",
            HOST,
            "/v1/datasets/d2",
            &[BEARER],
            r#"{"aclMode":"public","embeddings":{"enabled":true}}"#,
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    assert_eq!(
        created.json(),
        json!({"aclMode": "public", "datasetName": "d2", "description": null})
    );
    let settings = server
        .request(
            "GET",
            HOST,
            "/v1/datasets/d2/settings/embeddings",
            &[BEARER],
        )
        .await;
    assert_eq!(settings.status, StatusCode::OK, "{:?}", settings.body);
    assert_eq!(settings.json(), json!({"enabled": true, "status": "ready"}));

    let with_proj = server
        .send(
            "PUT",
            "localhost",
            "/v1/projects/p1/datasets/d3",
            &[BEARER],
            r#"{"aclMode":"private","embeddings":{"enabled":true,"projection":"{title}"}}"#,
        )
        .await;
    assert_eq!(with_proj.status, StatusCode::CREATED);
    let proj_settings = server
        .request(
            "GET",
            "localhost",
            "/v1/projects/p1/datasets/d3/settings/embeddings",
            &[BEARER],
        )
        .await;
    assert_eq!(proj_settings.status, StatusCode::OK);
    assert_eq!(
        proj_settings.json(),
        json!({"enabled": true, "projection": "{title}", "status": "ready"})
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn put_dataset_embeddings_drops_disabled_projection_and_caps_size(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    let disabled_with_proj = server
        .send(
            "PUT",
            HOST,
            "/v1/datasets/d4",
            &[BEARER],
            r#"{"embeddings":{"enabled":false,"projection":"{title}"}}"#,
        )
        .await;
    assert_eq!(disabled_with_proj.status, StatusCode::CREATED);
    let d4_settings = server
        .request(
            "GET",
            HOST,
            "/v1/datasets/d4/settings/embeddings",
            &[BEARER],
        )
        .await;
    assert_eq!(
        d4_settings.json(),
        json!({"enabled": false, "status": "disabled"})
    );

    let big = "x".repeat(Limits::DEFAULT.settings.max_value_bytes + 1);
    let body = json!({"embeddings": {"enabled": true, "projection": big}}).to_string();
    let too_big = server
        .send("PUT", HOST, "/v1/datasets/d5", &[BEARER], &body)
        .await;
    assert_eq!(too_big.status, StatusCode::BAD_REQUEST);
    assert_eq!(too_big.json()["error"]["type"], json!("validationError"));
}
