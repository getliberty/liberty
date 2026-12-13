//! The GraphQL management routes run `graphql.validate`, `graphql.deploy`
//! and `graphql.undeploy` through the management pipeline: their writes
//! are audited, their missing targets answer as the store statements they
//! replaced did, and the list stays the data-plane read it was (a member
//! with a custom role lists, though it manages nothing).

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{GrantGraphqlEnv, blog_spec_value, deploy_blog, deploy_body, send_json};

const LIST_PATH: &str = "/v2025-09-19/apis/graphql";

fn api_path(dataset: &str) -> String {
    format!("/v2025-09-19/apis/graphql/{dataset}/default")
}

#[sqlx::test]
async fn deploys_and_undeploys_are_audited(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantGraphqlEnv::new(pool, &connect, &[]).await;
    deploy_blog(&env.server, "d1", "default", &env.admin_token, true).await;
    let path = api_path("d1");
    let gone = send_json(&env.server, "DELETE", &path, Some(&env.admin_token), None).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{:?}", gone.body);

    let raw = PgPoolOptions::new().connect_with(connect).await.unwrap();
    let rows: Vec<(String, String, String, String, String, String)> = sqlx::query_as(
        "SELECT command, project_id || ' ' || target, actor_kind, front_end, outcome, change::text
         FROM audit_events ORDER BY event_id",
    )
    .fetch_all(&raw)
    .await
    .unwrap();
    let rows: Vec<(String, String, String, String, String, Value)> = rows
        .into_iter()
        .map(|(command, target, kind, front_end, outcome, change)| {
            let change = serde_json::from_str(&change).unwrap();
            (command, target, kind, front_end, outcome, change)
        })
        .collect();
    let row = |command: &str, change: Value| {
        let fixed = ["p1 default", "robot", "http", "applied"].map(str::to_owned);
        let [target, kind, front_end, outcome] = fixed;
        (command.to_owned(), target, kind, front_end, outcome, change)
    };
    let located = json!({"dataset": "d1", "tag": "default"});
    let deployed = json!({"dataset": "d1", "tag": "default", "playgroundEnabled": true});
    assert_eq!(
        rows,
        [
            row("graphql.deploy", json!({"after": deployed})),
            row("graphql.undeploy", json!({"before": located})),
        ],
        "validate and the list are reads: not audited"
    );
}

#[sqlx::test]
async fn missing_datasets_answer_as_before(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantGraphqlEnv::new(pool, &connect, &[]).await;
    let admin = Some(env.admin_token.as_str());
    let body = deploy_body(false, &blog_spec_value());
    let invalid = deploy_body(false, &json!({"generation": "gen2", "types": []}));
    let path = api_path("nosuch");
    let validate = format!("{path}/validate");
    for (method, route, payload) in [
        ("POST", validate.as_str(), &body),
        // A missing dataset is found missing before the specification is checked.
        ("POST", validate.as_str(), &invalid),
        ("PUT", path.as_str(), &body),
    ] {
        let res = send_json(&env.server, method, route, admin, Some(payload)).await;
        assert_eq!(
            res.status,
            StatusCode::NOT_FOUND,
            "{method}: {:?}",
            res.body
        );
        assert_eq!(res.json()["error"], "Dataset not found", "{method}");
    }
    // An invalid specification is refused before the deploy runs.
    let refused = send_json(&env.server, "PUT", &path, admin, Some(&invalid)).await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );
    let gone = send_json(&env.server, "DELETE", &path, admin, None).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND, "{:?}", gone.body);
    assert_eq!(gone.json()["message"], "GraphQL API not found");
}

#[sqlx::test]
async fn a_custom_role_member_lists_but_manages_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantGraphqlEnv::new(pool, &connect, &[]).await;
    deploy_blog(&env.server, "d1", "default", &env.admin_token, false).await;
    env.create_role(
        "reader",
        "Reader",
        r#"[{"filter":"_type == \"post\"","permissions":["read"]}]"#,
    )
    .await;
    let token = env.session_for("u-reader", "reader").await;

    let list = send_json(&env.server, "GET", LIST_PATH, Some(&token), None).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    assert_eq!(list.json()[0]["dataset"], "d1");
    let path = api_path("d1");
    let body = deploy_body(false, &blog_spec_value());
    for (method, route, payload) in [
        ("POST", format!("{path}/validate"), Some(&body)),
        ("PUT", path.clone(), Some(&body)),
        ("DELETE", path.clone(), None),
    ] {
        let res = send_json(&env.server, method, &route, Some(&token), payload).await;
        assert_eq!(
            res.status,
            StatusCode::FORBIDDEN,
            "{method}: {:?}",
            res.body
        );
    }
}
