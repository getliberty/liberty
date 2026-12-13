//! Management endpoints for GraphQL APIs: deploy, validate, list, undeploy,
//! HEAD generation headers, and infrastructure authorization.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{blog_spec_value, deploy_blog, deploy_body, send_json};
use crate::data::lake;

const LIST_PATH: &str = "/v2025-09-19/apis/graphql";
const API_PATH: &str = "/v2025-09-19/apis/graphql/d1/default";
const VALIDATE_PATH: &str = "/v2025-09-19/apis/graphql/d1/default/validate";
const EXEC_PATH: &str = "/v2023-08-01/graphql/d1/default";

/// Mutates the blog spec to remove `Post.title` (breaking) and add an enum
/// value `RANDOM` to `SortOrder` (dangerous).
fn modified_blog_spec() -> Value {
    let mut spec = blog_spec_value();
    let types = spec["types"].as_array_mut().unwrap();
    for ty in types.iter_mut() {
        if ty["name"] == "Post" {
            ty["fields"]
                .as_array_mut()
                .unwrap()
                .retain(|f| f["fieldName"] != "title");
        }
        if ty["name"] == "SortOrder" {
            ty["values"]
                .as_array_mut()
                .unwrap()
                .push(json!({"name": "RANDOM", "value": 3, "description": "Random"}));
        }
    }
    spec
}

#[sqlx::test]
async fn deploy_validate_list_undeploy_shapes(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = lake::store(pool, &connect, &[]).await;
    let server = super::fixture::server(store).await;
    let admin = Some("admin-token");

    // 1. Empty list before any deploy.
    let list = send_json(&server, "GET", LIST_PATH, admin, None).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    assert_eq!(list.json(), json!([]));

    // 2. Validate first deploy: valid with empty change lists.
    let initial_body = deploy_body(true, &blog_spec_value());
    let val = send_json(&server, "POST", VALIDATE_PATH, admin, Some(&initial_body)).await;
    assert_eq!(val.status, StatusCode::OK, "{:?}", val.body);
    assert_eq!(
        val.json(),
        json!({
            "valid": true,
            "validationError": null,
            "breakingChanges": [],
            "dangerousChanges": [],
        })
    );

    // 3. Deploy returns exact Sanity location shape.
    let deployed = send_json(&server, "PUT", API_PATH, admin, Some(&initial_body)).await;
    assert_eq!(deployed.status, StatusCode::OK, "{:?}", deployed.body);
    assert_eq!(
        deployed.json(),
        json!({"location": "/v1/graphql/d1/default"})
    );

    // 4. List returns deployed metadata.
    let list = send_json(&server, "GET", LIST_PATH, admin, None).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    let entries = list.json();
    let arr = entries.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["projectId"], "p1");
    assert_eq!(arr[0]["dataset"], "d1");
    assert_eq!(arr[0]["tag"], "default");
    assert_eq!(arr[0]["generation"], "gen3");
    assert_eq!(arr[0]["playgroundEnabled"], true);
    assert!(arr[0]["createdAt"].as_str().is_some());
    assert!(arr[0]["updatedAt"].as_str().is_some());

    // 5. Validate breaking + dangerous changes against deployed schema.
    let changed_body = deploy_body(false, &modified_blog_spec());
    let diff = send_json(&server, "POST", VALIDATE_PATH, admin, Some(&changed_body)).await;
    assert_eq!(diff.status, StatusCode::OK, "{:?}", diff.body);
    let diff_json = diff.json();
    assert_eq!(diff_json["valid"], true);
    assert_eq!(diff_json["validationError"], Value::Null);
    let breaking = diff_json["breakingChanges"].as_array().unwrap();
    assert!(
        breaking.iter().any(|c| c["type"] == "FIELD_REMOVED"),
        "expected FIELD_REMOVED in {breaking:?}"
    );
    let dangerous = diff_json["dangerousChanges"].as_array().unwrap();
    assert!(
        dangerous.iter().any(|c| c["type"] == "VALUE_ADDED_TO_ENUM"),
        "expected VALUE_ADDED_TO_ENUM in {dangerous:?}"
    );

    // 6. Validate invalid generation -> 400 with validationError.
    let bad_body = deploy_body(
        false,
        &json!({"generation": "gen2", "interfaces": [], "queries": [], "types": []}),
    );
    let bad_val = send_json(&server, "POST", VALIDATE_PATH, admin, Some(&bad_body)).await;
    assert_eq!(
        bad_val.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        bad_val.body
    );
    let bad_json = bad_val.json();
    assert_eq!(bad_json["valid"], false);
    assert!(
        bad_json["validationError"]
            .as_str()
            .unwrap()
            .contains("gen2")
    );

    // 7. Deploy with invalid spec is refused (400) without clobbering stored API.
    let bad_put = send_json(&server, "PUT", API_PATH, admin, Some(&bad_body)).await;
    assert_eq!(
        bad_put.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        bad_put.body
    );

    // 8. Undeploy -> 204; second undeploy -> 404 "GraphQL API not found".
    let del = send_json(&server, "DELETE", API_PATH, admin, None).await;
    assert_eq!(del.status, StatusCode::NO_CONTENT, "{:?}", del.body);
    let del_again = send_json(&server, "DELETE", API_PATH, admin, None).await;
    assert_eq!(
        del_again.status,
        StatusCode::NOT_FOUND,
        "{:?}",
        del_again.body
    );
    assert_eq!(del_again.json()["message"], "GraphQL API not found");

    // 9. List is empty again.
    let list_after = send_json(&server, "GET", LIST_PATH, admin, None).await;
    assert_eq!(list_after.status, StatusCode::OK);
    assert_eq!(list_after.json(), json!([]));
}

#[sqlx::test]
async fn generation_headers_on_head(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = lake::store(pool, &connect, &[]).await;
    let server = super::fixture::server(store).await;
    let admin = Some("admin-token");

    // Before deploy: both management and execution HEAD return 404.
    let head_mgmt = send_json(&server, "HEAD", API_PATH, admin, None).await;
    assert_eq!(head_mgmt.status, StatusCode::NOT_FOUND);
    let head_exec = send_json(&server, "HEAD", EXEC_PATH, None, None).await;
    assert_eq!(head_exec.status, StatusCode::NOT_FOUND);

    // Deploy with playground enabled.
    deploy_blog(&server, "d1", "default", "admin-token", true).await;

    for (path, token) in [(API_PATH, admin), (EXEC_PATH, None)] {
        let head = send_json(&server, "HEAD", path, token, None).await;
        assert_eq!(head.status, StatusCode::OK, "{path}");
        assert!(head.body.is_empty(), "{path}: HEAD body must be empty");
        assert_eq!(
            head.headers
                .get("x-sanity-graphql-generation")
                .and_then(|v| v.to_str().ok()),
            Some("gen3"),
            "{path}"
        );
        assert_eq!(
            head.headers
                .get("x-sanity-graphql-playground")
                .and_then(|v| v.to_str().ok()),
            Some("true"),
            "{path}"
        );
    }

    // Redeploy with playground disabled -> header flips to false.
    deploy_blog(&server, "d1", "default", "admin-token", false).await;
    let head_after = send_json(&server, "HEAD", API_PATH, admin, None).await;
    assert_eq!(head_after.status, StatusCode::OK);
    assert_eq!(
        head_after
            .headers
            .get("x-sanity-graphql-playground")
            .and_then(|v| v.to_str().ok()),
        Some("false")
    );
}

#[sqlx::test]
async fn editor_and_viewer_tokens_cannot_deploy_or_undeploy(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, &[]).await;
    let admin = lake::issue(&store, "p1", "administrator").await;
    let editor = lake::issue(&store, "p1", "editor").await;
    let viewer = lake::issue(&store, "p1", "viewer").await;
    let server = lake::token_server(store).await;
    let body = deploy_body(false, &blog_spec_value());

    // Anonymous is refused 401 across all management endpoints.
    for (method, path, payload) in [
        ("GET", LIST_PATH, None),
        ("HEAD", API_PATH, None),
        ("POST", VALIDATE_PATH, Some(&body)),
        ("PUT", API_PATH, Some(&body)),
        ("DELETE", API_PATH, None),
    ] {
        let res = send_json(&server, method, path, None, payload).await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{method} {path}");
    }

    // Viewer and editor may list (200), but are refused 403 on validate/deploy/undeploy/head.
    for token in [&viewer, &editor] {
        let list = send_json(&server, "GET", LIST_PATH, Some(token), None).await;
        assert_eq!(list.status, StatusCode::OK);

        for (method, path, payload) in [
            ("HEAD", API_PATH, None),
            ("POST", VALIDATE_PATH, Some(&body)),
            ("PUT", API_PATH, Some(&body)),
            ("DELETE", API_PATH, None),
        ] {
            let res = send_json(&server, method, path, Some(token), payload).await;
            assert_eq!(res.status, StatusCode::FORBIDDEN, "{method} {path}");
        }
    }

    // Administrator succeeds on deploy and undeploy.
    deploy_blog(&server, "d1", "default", &admin, false).await;
    let del = send_json(&server, "DELETE", API_PATH, Some(&admin), None).await;
    assert_eq!(del.status, StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn developer_session_manages_graphql_and_reads_workspace_manifests(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = super::fixture::GrantGraphqlEnv::new(pool, &connect, &[]).await;
    let token = env.session_for("dev", "developer").await;
    let body = deploy_body(false, &blog_spec_value());
    for (method, path, input, expected) in [
        ("POST", VALIDATE_PATH, Some(&body), StatusCode::OK),
        ("PUT", API_PATH, Some(&body), StatusCode::OK),
        ("HEAD", API_PATH, None, StatusCode::OK),
        ("DELETE", API_PATH, None, StatusCode::NO_CONTENT),
        (
            "GET",
            "/v2025-09-19/projects/p1/datasets/d1/schemas",
            None,
            StatusCode::OK,
        ),
    ] {
        let res = send_json(&env.server, method, path, Some(&token), input).await;
        assert_eq!(res.status, expected, "{method} {path}");
    }
}
