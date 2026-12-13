//! Workspace manifests on the global CLI endpoint.
use http::StatusCode;
use liberty_testkit::TestServer;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::server;
use crate::control::session::BEARER;

pub(in crate::control) const PATH: &str = "/v2025-03-01/projects/p1/datasets/d1/schemas";

pub(in crate::control) fn deployment(name: &str) -> Value {
    json!({"schemas":[{"version":"2025-05-01","workspace":{"name":name}, "schema":[{"name":"article","type":"document"}]}]})
}

async fn deploy(server: &TestServer, body: &Value) -> StatusCode {
    server
        .send("PUT", "localhost", PATH, &[BEARER], &body.to_string())
        .await
        .status
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn deployed_schemas_round_trip(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    let input = deployment("default");
    let status = deploy(&server, &input).await;
    assert!(status.is_success(), "{status}");
    let result = server.request("GET", "localhost", PATH, &[BEARER]).await;
    assert_eq!(result.status, StatusCode::OK);
    let list = result.json();
    assert_eq!(list[0]["_id"], "_.schemas.default");
    assert_eq!(list[0]["_type"], "system.schema");
    let manifest: Value = serde_json::from_str(list[0]["schema"].as_str().unwrap()).unwrap();
    assert_eq!(manifest, input["schemas"][0]["schema"]);
}

async fn get(server: &TestServer, suffix: &str) -> Value {
    let response = server
        .request("GET", "localhost", &format!("{PATH}{suffix}"), &[BEARER])
        .await;
    assert_eq!(response.status, StatusCode::OK);
    response.json()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn replacement_preserves_created_at_siblings_and_tags(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    let mut base = deployment("dev.us");
    let mut tagged = base.clone();
    tagged["schemas"][0]["tag"] = json!("canary");
    for schema in [&base, &tagged, &deployment("default")] {
        assert!(deploy(&server, schema).await.is_success());
    }
    let id = "/_.schemas.dev_us";
    let first = get(&server, id).await;
    assert!(first[0]["_createdAt"].is_string());
    base["schemas"][0]["workspace"]["title"] = json!("A new title");
    base["schemas"][0]["schema"][0]["type"] = json!("object");
    assert!(deploy(&server, &base).await.is_success());
    let replaced = get(&server, id).await;
    assert_eq!(replaced[0]["_createdAt"], first[0]["_createdAt"]);
    assert_eq!(replaced[0]["workspace"], base["schemas"][0]["workspace"]);
    assert_ne!(replaced[0]["schema"], first[0]["schema"]);
    assert_eq!(get(&server, "").await.as_array().unwrap().len(), 3);
    let tag = "/_.schemas.dev_us.tag.canary";
    assert_eq!(get(&server, tag).await[0]["schema"], first[0]["schema"]);
    for deleted in [true, false] {
        let response = server
            .request("DELETE", "localhost", &format!("{PATH}{tag}"), &[BEARER])
            .await;
        assert_eq!(response.json(), json!({"deleted":deleted}));
    }
    assert_eq!(get(&server, tag).await, json!([]));
    assert_eq!(get(&server, id).await, replaced);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn invalid_schema_and_normalized_collisions_never_replace_a_workspace(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    let original = deployment("dev.us");
    assert!(deploy(&server, &original).await.is_success());
    let before = get(&server, "").await;
    let mut invalid_tag = original.clone();
    invalid_tag["schemas"][0]["tag"] = json!("tag.invalid");
    let mut invalid_version = original.clone();
    invalid_version["schemas"][0]["version"] = json!("future");
    let mut invalid_schema = original.clone();
    invalid_schema["schemas"][0]["schema"] = json!([{"type":"object"}]);
    let batch = json!({"schemas":[original["schemas"][0],original["schemas"][0]]});
    for input in [
        deployment("dev_us"),
        deployment(""),
        invalid_tag,
        invalid_version,
        invalid_schema,
        batch,
    ] {
        assert_eq!(
            deploy(&server, &input).await,
            StatusCode::BAD_REQUEST,
            "{input}"
        );
    }
    assert_eq!(get(&server, "").await, before);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn recreated_dataset_never_inherits_a_schema(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    let input = deployment("default");
    assert!(deploy(&server, &input).await.is_success());
    let dataset = "/v1/projects/p1/datasets/d1";
    assert_eq!(
        server
            .request("DELETE", "localhost", dataset, &[BEARER])
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        server
            .request("GET", "localhost", PATH, &[BEARER])
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(deploy(&server, &input).await, StatusCode::NOT_FOUND);
    assert_eq!(
        server
            .send("PUT", "localhost", dataset, &[BEARER], "{}")
            .await
            .status,
        StatusCode::CREATED
    );
    assert_eq!(get(&server, "").await, json!([]));
}

#[sqlx::test]
async fn schemas_require_deploy_permission_even_on_a_public_dataset(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use crate::data::lake;
    let store = lake::store(pool, &connect, &[]).await;
    let viewer = lake::issue(&store, "p1", "viewer").await;
    let editor = lake::issue(&store, "p1", "editor").await;
    let admin = lake::issue(&store, "p1", "administrator").await;
    let server = lake::token_server(store).await;
    let body = deployment("default").to_string();
    let item = format!("{PATH}/_.schemas.default");
    for (method, path) in [
        ("PUT", PATH),
        ("GET", PATH),
        ("GET", &item),
        ("DELETE", &item),
    ] {
        assert_eq!(
            server
                .send(method, "localhost", path, &[], &body)
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
        for token in [&viewer, &editor] {
            let bearer = format!("Bearer {token}");
            let response = server
                .send(
                    method,
                    "localhost",
                    path,
                    &[("authorization", &bearer)],
                    &body,
                )
                .await;
            assert_eq!(response.status, StatusCode::FORBIDDEN, "{path} {method}");
        }
    }
    let bearer = format!("Bearer {admin}");
    let auth = [("authorization", bearer.as_str())];
    assert!(
        server
            .send("PUT", "localhost", PATH, &auth, &body)
            .await
            .status
            .is_success()
    );
    let other = PATH.replace("/p1/", "/p2/");
    assert_eq!(
        server
            .request("GET", "localhost", &other, &auth)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        server
            .request("GET", "p2.localhost", PATH, &auth)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn concurrent_deploys_share_one_bounded_collection(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use liberty_core::ManagementLimits;
    // Force the snapshot mode an operator might set globally. The check
    // verifies isolation on the actual inserts regardless of task timing.
    let setup = sqlx::PgPool::connect_with(connect.clone()).await.unwrap();
    sqlx::query(
        "ALTER TABLE public.workspace_schemas ADD CONSTRAINT observes_prior_writes
                 CHECK (current_setting('transaction_isolation') = 'read committed')",
    )
    .execute(&setup)
    .await
    .unwrap();
    setup.close().await;
    let connect = connect.options([("default_transaction_isolation", "repeatable read")]);
    let server = server(pool, connect).await;
    for n in 1..ManagementLimits::MAX_WORKSPACE_SCHEMAS {
        assert!(
            deploy(&server, &deployment(&format!("workspace{n}")))
                .await
                .is_success()
        );
    }
    let left = deployment("left");
    let right = deployment("right");
    let (a, b) = tokio::join!(deploy(&server, &left), deploy(&server, &right));
    assert!(matches!(
        (a, b),
        (StatusCode::NO_CONTENT, StatusCode::BAD_REQUEST)
            | (StatusCode::BAD_REQUEST, StatusCode::NO_CONTENT)
    ));
    assert_eq!(
        get(&server, "").await.as_array().unwrap().len(),
        usize::try_from(ManagementLimits::MAX_WORKSPACE_SCHEMAS).unwrap()
    );
    assert!(
        deploy(&server, &deployment("workspace1"))
            .await
            .is_success()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn independent_projects_can_deploy_the_same_workspace(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use crate::control::session;
    let projects = ["p1", "p2"];
    let state = session::seeded(pool, connect, &projects).await;
    let server =
        liberty_testkit::spawn_server(session::token_for(state, &projects).build().unwrap()).await;
    let input = deployment("default");
    assert!(deploy(&server, &input).await.is_success());
    let other = PATH.replace("/p1/", "/p2/");
    let response = server.request("GET", "localhost", &other, &[BEARER]).await;
    assert_eq!(response.json(), json!([]));
    let mut second = input.clone();
    second["schemas"][0]["workspace"]["title"] = json!("Second");
    assert!(
        server
            .send("PUT", "localhost", &other, &[BEARER], &second.to_string())
            .await
            .status
            .is_success()
    );
    assert_eq!(
        get(&server, "").await[0]["workspace"],
        input["schemas"][0]["workspace"]
    );
    assert_eq!(
        server
            .request("GET", "localhost", &other, &[BEARER])
            .await
            .json()[0]["workspace"],
        second["schemas"][0]["workspace"]
    );
}
