//! A project token's effective document permissions and Studio ACL agree.
//! Human review: a grant added by a second role must stay filter-scoped.

use http::StatusCode;
use liberty_core::ProjectId;
use liberty_store::RobotResourceKind;
use liberty_testkit::seed_robot_token;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::fixture::{MUTATE_D1, WriteGrantEnv, assert_insufficient_permissions};

const ACL: &str = "/v2025-02-19/projects/p1/datasets/d1/acl";

async fn robot(env: &WriteGrantEnv, names: &[&str]) -> String {
    let store = &env.store;
    let project: ProjectId = "p1".parse().unwrap();
    let (id, token) = seed_robot_token(store, &project, "viewer", "viewer").await;
    store
        .access()
        .robot_memberships()
        .upsert(&id, RobotResourceKind::Project, project.as_str(), names)
        .await
        .unwrap();
    token.expose().to_owned()
}

async fn assert_create(
    env: &WriteGrantEnv,
    token: &str,
    kind: &str,
    id: &str,
    expected: StatusCode,
) {
    let body = json!({"mutations":[{"create":{"_id":id,"_type":kind}}]});
    let (status, response) = env.post(MUTATE_D1, Some(token), &body).await;
    assert_eq!(status, expected, "{response}");
    if status == StatusCode::FORBIDDEN {
        assert_insufficient_permissions(status, &response);
        assert!(env.doc_raw("d1", id).await.is_null());
    }
}

#[sqlx::test]
async fn viewer_and_custom_writer_combine_without_widening_writes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    let create = json!({"filter":"_type == \"article\"","permissions":["create"]});
    env.create_role("articles", "Articles", &json!([create]).to_string())
        .await;
    let token = robot(&env, &["viewer", "articles"]).await;
    let (status, acl) = env.get(ACL, Some(&token)).await;
    assert_eq!(status, StatusCode::OK);
    let grants = acl.as_array().unwrap();
    assert!(grants.contains(&create), "{acl}");
    assert!(grants.iter().any(|g| {
        g["permissions"]
            .as_array()
            .unwrap()
            .contains(&json!("read"))
    }));
    assert_create(&env, &token, "article", "accepted", StatusCode::OK).await;
    assert_create(&env, &token, "note", "refused", StatusCode::FORBIDDEN).await;
    env.store
        .access()
        .roles()
        .delete_custom(&"p1".parse().unwrap(), "articles")
        .await
        .unwrap();
    assert_create(
        &env,
        &token,
        "article",
        "after-delete",
        StatusCode::FORBIDDEN,
    )
    .await;
}

#[sqlx::test]
async fn two_custom_roles_contribute_independently_in_either_order(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    for kind in ["article", "note"] {
        let grants =
            json!([{"filter":format!("_type == \"{kind}\""),"permissions":["read","create"]}]);
        env.create_role(kind, kind, &grants.to_string()).await;
    }
    for names in [["note", "article"], ["article", "note"]] {
        let token = robot(&env, &names).await;
        for kind in ["article", "note"] {
            assert_create(
                &env,
                &token,
                kind,
                &format!("{}-{kind}", names[0]),
                StatusCode::OK,
            )
            .await;
        }
        assert_create(
            &env,
            &token,
            "other",
            &format!("{}-other", names[0]),
            StatusCode::FORBIDDEN,
        )
        .await;
    }
}

#[sqlx::test]
async fn role_labels_match_on_current_user_and_project_without_hiding_secondary_roles(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    env.create_role("notes", "Note reviewers", "[]").await;
    let token = robot(&env, &["notes", "contributor"]).await;
    let (status, me) = env.get("/v2025-02-19/users/me", Some(&token)).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    let (status, project) = env.get("/v2025-02-19/projects/p1", Some(&token)).await;
    assert_eq!(status, StatusCode::OK, "{project}");
    let caller = project["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == me["id"])
        .unwrap();
    for row in [&me, caller] {
        assert_eq!(row["role"], "contributor");
        let labels = row["roles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(labels, ["contributor", "notes"]);
        assert_eq!(row["roles"][1]["title"], "Note reviewers");
    }
}

#[sqlx::test]
async fn missing_custom_role_never_supplies_a_fallback_viewer(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    let read = json!({"filter":"_type == \"note\"","permissions":["read"]});
    env.create_role("notes", "Notes", &json!([read]).to_string())
        .await;
    let token = robot(&env, &["absent", "notes"]).await;
    let (status, me) = env.get("/v2025-02-19/users/me", Some(&token)).await;
    assert_eq!(status, StatusCode::OK);
    let roles = me["roles"].as_array().unwrap();
    assert!(roles.contains(&json!({"name": "absent", "title": "Absent"})));
    assert!(roles.contains(&json!({"name": "notes", "title": "Notes"})));
    let (status, acl) = env.get(ACL, Some(&token)).await;
    assert_eq!(status, StatusCode::OK, "{acl}");
    assert_eq!(acl, json!([read]));
    assert_create(&env, &token, "note", "unauthorized", StatusCode::FORBIDDEN).await;
}

#[sqlx::test]
async fn secondary_viewer_supplies_comment_grants_only_on_the_addon(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    let (status, setup) = env
        .post(
            "/v2025-02-19/comments/d1/setup",
            Some(&env.admin_token),
            &json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{setup}");
    let token = robot(&env, &["contributor", "viewer"]).await;
    let create = json!({"mutations":[{"create":{"_id":"reply","_type":"comment","text":"hello"}}]});
    let (status, resp) = env
        .post(
            "/v2025-02-19/data/mutate/d1-comments?returnIds=true",
            Some(&token),
            &create,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    let (status, resp) = env.post(MUTATE_D1, Some(&token), &create).await;
    assert_insufficient_permissions(status, &resp);
}
