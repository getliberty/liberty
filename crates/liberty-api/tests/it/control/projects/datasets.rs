//! Dataset creation, deletion and embeddings settings (oracle fixtures
//! `dataset-create-delete` and `embeddings-settings`; Plan-Task: CS3).

use http::StatusCode;
use liberty_testkit::spawn_server;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::server;
use crate::control::session::{self, BEARER, HOST, OTHER_HOST};

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn put_dataset_creates_and_lists(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    let created = server
        .send(
            "PUT",
            HOST,
            "/v2025-02-19/datasets/d2",
            &[BEARER],
            r#"{"aclMode":"private"}"#,
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    assert_eq!(
        created.json(),
        json!({"datasetName": "d2", "aclMode": "private", "description": null})
    );

    let names: Vec<_> = server
        .request("GET", HOST, "/v2025-02-19/datasets", &[BEARER])
        .await
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|dataset| dataset["name"].clone())
        .collect();
    assert_eq!(names, [json!("d1"), json!("d2")]);

    let again = server
        .send("PUT", HOST, "/v2025-02-19/datasets/d2", &[BEARER], "{}")
        .await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);
    let custom = server
        .send(
            "PUT",
            HOST,
            "/v2025-02-19/datasets/d3",
            &[BEARER],
            r#"{"aclMode":"custom"}"#,
        )
        .await;
    assert_eq!(custom.status, StatusCode::BAD_REQUEST);
    let anonymous = server
        .send("PUT", HOST, "/v2025-02-19/datasets/d4", &[], "{}")
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
}

/// `client.datasets.create(name)` sends no body at all; with options it
/// sends `{aclMode?, description?, embeddings?}` (`DatasetCreateOptions`).
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn put_dataset_body_is_optional(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    let bare = server
        .send("PUT", HOST, "/v1/datasets/d2", &[BEARER], "")
        .await;
    assert_eq!(bare.status, StatusCode::CREATED, "{:?}", bare.body);
    assert_eq!(
        bare.json(),
        json!({"datasetName": "d2", "aclMode": "public", "description": null})
    );

    let disabled = server
        .send(
            "PUT",
            HOST,
            "/v1/datasets/d3",
            &[BEARER],
            r#"{"aclMode":"public","description":"notes","embeddings":{"enabled":false}}"#,
        )
        .await;
    assert_eq!(disabled.status, StatusCode::CREATED, "{:?}", disabled.body);
    assert_eq!(
        disabled.json(),
        json!({"datasetName": "d3", "aclMode": "public", "description": "notes"})
    );
}

/// `DELETE /datasets/{name}` and `DELETE /projects/{p}/datasets/{name}`:
/// 200 `{"deleted": true}`, idempotent for missing datasets, tombstones
/// through MD4 so the name is immediately free.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn delete_dataset_is_idempotent_and_tombstones(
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
    assert_eq!(created.status, StatusCode::CREATED);

    for path in ["/v1/datasets/d2", "/v1/datasets/d2"] {
        let deleted = server.request("DELETE", HOST, path, &[BEARER]).await;
        assert_eq!(deleted.status, StatusCode::OK, "{:?}", deleted.body);
        assert_eq!(deleted.json(), json!({"deleted": true}));
    }

    let gone = server
        .request(
            "GET",
            HOST,
            "/v1/datasets/d2/settings/embeddings",
            &[BEARER],
        )
        .await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);

    let recreated = server
        .send("PUT", HOST, "/v1/datasets/d2", &[BEARER], "")
        .await;
    assert_eq!(recreated.status, StatusCode::CREATED);
    let fresh = server
        .request(
            "GET",
            HOST,
            "/v1/datasets/d2/settings/embeddings",
            &[BEARER],
        )
        .await;
    assert_eq!(
        fresh.json(),
        json!({"enabled": false, "status": "disabled"})
    );

    let via_project = server
        .request(
            "DELETE",
            "localhost",
            "/v1/projects/p1/datasets/d2",
            &[BEARER],
        )
        .await;
    assert_eq!(via_project.status, StatusCode::OK);
    assert_eq!(via_project.json(), json!({"deleted": true}));

    let anonymous = server
        .request("DELETE", HOST, "/v1/datasets/nope", &[])
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);

    // Foreign host returns 404; token scoped to p1 only gets 401 on p2.
    let unauthorized_project = server
        .request(
            "DELETE",
            "localhost",
            "/v1/projects/p2/datasets/d1",
            &[BEARER],
        )
        .await;
    assert_eq!(unauthorized_project.status, StatusCode::UNAUTHORIZED);
    let foreign_host = server
        .request(
            "DELETE",
            OTHER_HOST,
            "/v1/projects/p1/datasets/d1",
            &[BEARER],
        )
        .await;
    assert_eq!(foreign_host.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn delete_dataset_unknown_project_is_sio_404_pnf(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let state = session::token_for(
        session::seeded(pool, connect, &[session::PROJECT]).await,
        &[session::PROJECT, "p2"],
    )
    .build()
    .unwrap();
    let server = spawn_server(state).await;
    let unknown_project = server
        .request(
            "DELETE",
            "localhost",
            "/v1/projects/p2/datasets/d1",
            &[BEARER],
        )
        .await;
    assert_eq!(unknown_project.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown_project.json()["errorCode"], json!("SIO-404-PNF"));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn delete_dataset_tombstones_attached_comments_addon(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    let setup = server
        .send(
            "POST",
            HOST,
            "/v2025-02-19/comments/d1/setup",
            &[BEARER],
            "",
        )
        .await;
    assert_eq!(setup.status, StatusCode::OK, "{:?}", setup.body);
    let addon_name = setup.json()["datasetName"].as_str().unwrap().to_owned();

    let deleted = server
        .request("DELETE", HOST, "/v1/datasets/d1", &[BEARER])
        .await;
    assert_eq!(deleted.status, StatusCode::OK);
    assert_eq!(deleted.json(), json!({"deleted": true}));

    let addon_gone = server
        .request(
            "GET",
            HOST,
            &format!("/v1/datasets/{addon_name}/settings/embeddings"),
            &[BEARER],
        )
        .await;
    assert_eq!(addon_gone.status, StatusCode::NOT_FOUND);
}

/// An HTTP delete runs the one scoped delete: the dataset's GraphQL API
/// and dataset webhook go with it (a re-created dataset inherits neither);
/// a webhook on every dataset (`*`) stays.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn delete_dataset_drops_its_scoped_resources(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect.clone()).await;
    let raw = PgPoolOptions::new().connect_with(connect).await.unwrap();
    let seed = [
        "INSERT INTO graphql_apis (project_id, dataset_name, tag, generation, playground_enabled, spec)
         VALUES ('p1', 'd1', 'default', 'gen3', false, '{}')",
        "INSERT INTO webhooks (webhook_id, project_id, dataset_name, name, url, http_method,
                               api_version, rule, created_by)
         SELECT 'h-' || d, 'p1', d, d, 'https://example.test/hook', 'POST', 'v2025-01-01',
                '{\"on\": [\"create\"]}', 'seed' FROM unnest(ARRAY['d1', '*']) AS d",
    ];
    for statement in seed {
        sqlx::query(statement).execute(&raw).await.unwrap();
    }
    let deleted = server
        .request("DELETE", HOST, "/v1/datasets/d1", &[BEARER])
        .await;
    assert_eq!(deleted.status, StatusCode::OK, "{:?}", deleted.body);
    let left: Vec<String> = sqlx::query_scalar(
        "SELECT 'graphql ' || dataset_name FROM graphql_apis
         UNION ALL SELECT 'hook ' || dataset_name FROM webhooks ORDER BY 1",
    )
    .fetch_all(&raw)
    .await
    .unwrap();
    assert_eq!(left, ["hook *"]);
}
