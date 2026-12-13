//! Authorization, cross-project token isolation, host routing, and edge-case
//! HTTP tests for `POST /v{v}/comments/{dataset}/setup`.

use http::StatusCode;
use liberty_api::HostConfig;
use liberty_core::{AclMode, DatasetScope};
use liberty_store::NewProject;
use liberty_wire::hosts::{LOCAL_API_SUFFIX, SANITY_HOSTS};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::setup::SETUP_D1;
use crate::data::lake::{
    ADMIN, GLOBAL_HOST, HOST, dataset_in, issue, server_with, store, token_server,
};

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn setup_requires_write_on_parent(pool: PgPoolOptions, connect: PgConnectOptions) {
    let st = store(pool, &connect, &[]).await;
    let d2 = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d2".parse().unwrap(),
    };
    dataset_in(&st, &d2, AclMode::Public).await;
    let viewer = format!("Bearer {}", issue(&st, "p1", "viewer").await);
    let editor = format!("Bearer {}", issue(&st, "p1", "editor").await);
    let admin = format!("Bearer {}", issue(&st, "p1", "administrator").await);
    let srv = token_server(st).await;

    // Anonymous gets 401 SIO-401-ANF for existing, missing, and syntactically
    // invalid dataset names (authz runs before DatasetName & dataset lookup).
    for path in [
        SETUP_D1,
        "/v2025-02-19/comments/missing/setup",
        "/v2025-02-19/comments/BadName!/setup",
    ] {
        let anon = srv.send("POST", HOST, path, &[], "").await;
        assert_eq!(anon.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(anon.json()["errorCode"], json!("SIO-401-ANF"), "{path}");
    }

    // Viewer gets 403 insufficientPermissionsError before DatasetName & lookup.
    for path in [
        SETUP_D1,
        "/v2025-02-19/comments/missing/setup",
        "/v2025-02-19/comments/BadName!/setup",
    ] {
        let denied = srv
            .send("POST", HOST, path, &[("authorization", &viewer)], "")
            .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            denied.json()["error"]["items"][0]["error"]["type"],
            json!("insufficientPermissionsError"),
            "{path}"
        );
    }

    // Editor and administrator may create comments addons.
    let ok_editor = srv
        .send("POST", HOST, SETUP_D1, &[("authorization", &editor)], "")
        .await;
    assert_eq!(ok_editor.status, StatusCode::OK, "{:?}", ok_editor.body);
    assert_eq!(
        ok_editor.json(),
        json!({"datasetName": "d1-comments", "response": "ok"})
    );

    let ok_admin = srv
        .send(
            "POST",
            HOST,
            "/v2025-02-19/comments/d2/setup",
            &[("authorization", &admin)],
            "",
        )
        .await;
    assert_eq!(ok_admin.status, StatusCode::OK, "{:?}", ok_admin.body);
    assert_eq!(
        ok_admin.json(),
        json!({"datasetName": "d2-comments", "response": "ok"})
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn cross_project_tokens_are_refused_with_401(pool: PgPoolOptions, connect: PgConnectOptions) {
    let st = store(pool, &connect, &[]).await;
    st.catalog()
        .upsert_project(&NewProject::in_default_organization(
            "p2".parse().unwrap(),
            "P2",
        ))
        .await
        .unwrap();
    let p2_admin = format!("Bearer {}", issue(&st, "p2", "administrator").await);
    let p2_editor = format!("Bearer {}", issue(&st, "p2", "editor").await);
    let p1_admin = format!("Bearer {}", issue(&st, "p1", "administrator").await);
    let srv = token_server(st).await;

    for token in [&p2_admin, &p2_editor] {
        let refused = srv
            .send("POST", HOST, SETUP_D1, &[("authorization", token)], "")
            .await;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
        assert_eq!(refused.json()["errorCode"], json!("SIO-401-ANF"));
    }

    // No addon dataset was created in p1.
    let listed = srv
        .request(
            "GET",
            HOST,
            "/v2025-02-19/projects/p1/datasets?datasetProfile=comments",
            &[("authorization", &p1_admin)],
        )
        .await;
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(listed.json(), json!([]));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn setup_enforces_host_rules_and_rejects_edge_cases(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let st = store(pool, &connect, &[]).await;
    let long_name = "a".repeat(60);
    let long_scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: long_name.parse().unwrap(),
    };
    dataset_in(&st, &long_scope, AclMode::Public).await;

    let hosts = HostConfig::new(vec![
        LOCAL_API_SUFFIX.to_owned(),
        SANITY_HOSTS[0].api.to_owned(),
    ])
    .unwrap();
    let srv = server_with(st, |b| b.hosts(hosts)).await;

    // Global host -> 400 ProjectRequired.
    let global = srv.send("POST", GLOBAL_HOST, SETUP_D1, &[ADMIN], "").await;
    assert_eq!(global.status, StatusCode::BAD_REQUEST, "{:?}", global.body);
    assert!(
        global.json()["message"]
            .as_str()
            .unwrap()
            .contains("needs a project"),
        "{}",
        global.json()
    );

    // CDN host -> 404 Not Found.
    let cdn = srv
        .send("POST", SANITY_HOSTS[0].cdn, SETUP_D1, &[ADMIN], "")
        .await;
    assert_eq!(cdn.status, StatusCode::NOT_FOUND, "{:?}", cdn.body);

    // Addon-on-addon via HTTP -> 404 and no nested addon created.
    let created = srv.send("POST", HOST, SETUP_D1, &[ADMIN], "").await;
    assert_eq!(created.status, StatusCode::OK);
    let nested = srv
        .send(
            "POST",
            HOST,
            "/v2025-02-19/comments/d1-comments/setup",
            &[ADMIN],
            "",
        )
        .await;
    assert_eq!(nested.status, StatusCode::NOT_FOUND, "{:?}", nested.body);
    let listed = srv
        .request(
            "GET",
            HOST,
            "/v2025-02-19/datasets?datasetProfile=comments",
            &[ADMIN],
        )
        .await;
    assert_eq!(listed.json().as_array().map(Vec::len), Some(1));

    // Over-long parent dataset name via HTTP -> 400 validationError.
    let too_long = srv
        .send(
            "POST",
            HOST,
            &format!("/v2025-02-19/comments/{long_name}/setup"),
            &[ADMIN],
            "",
        )
        .await;
    assert_eq!(
        too_long.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        too_long.body
    );
    assert_eq!(
        too_long.json()["error"]["type"],
        json!("validationError"),
        "{}",
        too_long.json()
    );
}
