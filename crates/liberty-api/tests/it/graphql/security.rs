//! Adversarial security, isolation, wire-envelope and grant regression tests
//! for GraphQL APIs (MG3 senior audit follow-up).

use http::StatusCode;
use liberty_core::{AclMode, DatasetScope};
use liberty_store::{DocumentBody, NewProject};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{
    BLOG_DOCS, GrantGraphqlEnv, HOST, blog_spec_value, deploy_blog, graphql_post, send_json,
};
use crate::data::lake;

const EXEC_PATH: &str = "/v2025-02-19/graphql/d1/default";

fn assert_graphql_400(status: StatusCode, body: &Value, expected: &str) {
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let errors = body["errors"]
        .as_array()
        .unwrap_or_else(|| panic!("expected GraphQL errors array, got {body}"));
    assert!(!errors.is_empty(), "{body}");
    let msg = errors[0]["message"].as_str().unwrap_or("");
    assert!(
        msg.to_ascii_lowercase().contains(expected),
        "expected {expected:?} in {msg:?} (body: {body})"
    );
}

#[sqlx::test]
async fn anonymous_perspectives_never_expose_drafts_or_versions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = &[
        r#"{"_id":"post-1","_type":"blog.post","title":"Published"}"#,
        r#"{"_id":"drafts.post-1","_type":"blog.post","title":"Secret Draft"}"#,
        r#"{"_id":"versions.r1.post-1","_type":"blog.post","title":"Secret Release"}"#,
    ];
    let store = lake::store(pool, &connect, docs).await;
    let server = super::fixture::server(store).await;
    deploy_blog(&server, "d1", "default", "admin-token", false).await;

    let query = "{ allPost(sort: [{ _id: ASC }]) { _id title } }";
    for perspective in ["drafts", "raw", "r1,drafts"] {
        let path = format!("{EXEC_PATH}?perspective={perspective}");
        let (status, body) = graphql_post(&server, &path, None, query, None).await;
        assert_eq!(status, StatusCode::OK, "perspective={perspective}: {body}");
        assert_eq!(
            body,
            json!({"data": {"allPost": [{"_id": "post-1", "title": "Published"}]}}),
            "perspective={perspective} leaked non-published doc"
        );
    }
}

#[sqlx::test]
async fn cross_project_isolation_on_graphql_list(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantGraphqlEnv::new(pool, &connect, &[]).await;
    deploy_blog(&env.server, "d1", "default", &env.admin_token, false).await;

    // Create a second project `p2` with its own token and user membership.
    let p2: liberty_core::ProjectId = "p2".parse().unwrap();
    env.store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(p2.clone(), "P2"))
        .await
        .unwrap();
    let p2_token = lake::issue(&env.store, "p2", "administrator").await;
    let other_user_session = env
        .session_for_project(&p2, "u-other", "administrator")
        .await;

    // A foreign project's token does not authenticate on p1 (401); a
    // session is user-wide, so a non-member's signs in but holds no role
    // there and is refused as a signed-in caller without access (403,
    // owner decisions F6).
    for (token, refused) in [
        (&p2_token, StatusCode::UNAUTHORIZED),
        (&other_user_session, StatusCode::FORBIDDEN),
    ] {
        let res = send_json(
            &env.server,
            "GET",
            "/v2025-09-19/apis/graphql",
            Some(token),
            None,
        )
        .await;
        assert_eq!(res.status, refused, "{:?}", res.body);
    }
}

#[sqlx::test]
async fn custom_acl_dataset_refuses_anonymous(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = lake::store(pool, &connect, &[]).await;
    let custom_scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "customds".parse().unwrap(),
    };
    lake::dataset_in(&store, &custom_scope, AclMode::Custom).await;
    let handle = store.dataset(&custom_scope).await.unwrap();
    let docs: Vec<Result<_, std::convert::Infallible>> = BLOG_DOCS
        .iter()
        .map(|text| Ok(DocumentBody::from_json((*text).to_owned()).unwrap()))
        .collect();
    store.import(&handle, docs, "seed").await.unwrap();

    let server = super::fixture::server(store).await;
    deploy_blog(&server, "customds", "default", "admin-token", false).await;
    let exec = "/v2023-08-01/graphql/customds/default";

    let (status, _) = graphql_post(&server, exec, None, "{ allPost { _id } }", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = graphql_post(
        &server,
        exec,
        None,
        "{ __schema { queryType { name } } }",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let head = send_json(&server, "HEAD", exec, None, None).await;
    assert_eq!(head.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn get_and_post_wire_inputs_and_error_envelopes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, BLOG_DOCS).await;
    let priv_scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "priv".parse().unwrap(),
    };
    lake::dataset_in(&store, &priv_scope, AclMode::Private).await;
    let server = super::fixture::server(store).await;
    deploy_blog(&server, "d1", "default", "admin-token", false).await;
    deploy_blog(&server, "priv", "default", "admin-token", false).await;

    // 1. GET with variables + operationName succeeds.
    let get_ok = send_json(
        &server,
        "GET",
        "/v2025-02-19/graphql/d1/default?query=query%20One(%24id%3A%20ID!)%20%7B%20Post(id%3A%20%24id)%20%7B%20title%20%7D%20%7D%20query%20Two%20%7B%20allAuthor%20%7B%20name%20%7D%20%7D&operationName=One&variables=%7B%22id%22%3A%22post-2%22%7D",
        None,
        None,
    )
    .await;
    assert_eq!(get_ok.status, StatusCode::OK, "{:?}", get_ok.body);
    assert_eq!(
        get_ok.json(),
        json!({"data": {"Post": {"title": "Second Post"}}})
    );

    // 2. GET missing query / invalid variables JSON / non-object variables -> 400 GraphQL error.
    for (suffix, expect) in [
        ("", "query"),
        (
            "?query=%7B%20allPost%20%7B%20_id%20%7D%20%7D&variables=not-json",
            "variables",
        ),
        (
            "?query=%7B%20allPost%20%7B%20_id%20%7D%20%7D&variables=123",
            "object",
        ),
    ] {
        let res = send_json(&server, "GET", &format!("{EXEC_PATH}{suffix}"), None, None).await;
        assert_graphql_400(res.status, &res.json(), expect);
    }

    // 3. POST with variables: null succeeds.
    let res = send_json(
        &server,
        "POST",
        EXEC_PATH,
        None,
        Some(&json!({"query": "{ Post(id: \"post-1\") { title } }", "variables": null})),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
    assert_eq!(
        res.json(),
        json!({"data": {"Post": {"title": "First Post"}}})
    );

    // 4. POST malformed inputs -> 400 GraphQL error envelope (never Lake/Boom).
    for (raw_body, expect) in [
        (
            r#"{"query": "{ allPost { _id } }", "variables": "bad"}"#,
            "object",
        ),
        ("{}", "query"),
        (r#"{"query": 123}"#, "invalid"),
        ("{not json", "invalid"),
    ] {
        let res = server
            .send(
                "POST",
                HOST,
                EXEC_PATH,
                &[("content-type", "application/json")],
                raw_body,
            )
            .await;
        let body: Value = serde_json::from_slice(&res.body).unwrap_or(Value::Null);
        assert_graphql_400(res.status, &body, expect);
    }

    // 5. POST invalid JSON to private dataset without token -> 401 (never 400).
    let priv_res = server
        .send(
            "POST",
            HOST,
            "/v2025-02-19/graphql/priv/default",
            &[("content-type", "application/json")],
            "{not json",
        )
        .await;
    assert_eq!(priv_res.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn deploy_accepts_extra_cli_fields(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = lake::store(pool, &connect, &[]).await;
    let server = super::fixture::server(store).await;
    let body = json!({
        "enablePlayground": false,
        "nonNullDocumentFields": true,
        "futureCliField": "v9",
        "schema": blog_spec_value(),
    });
    let res = send_json(
        &server,
        "PUT",
        "/v2025-09-19/apis/graphql/d1/default",
        Some("admin-token"),
        Some(&body),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
    assert_eq!(res.json(), json!({"location": "/v1/graphql/d1/default"}));
}

#[sqlx::test]
async fn raw_alias_field_respects_custom_read_grant(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = &[
        r#"{"_id":"post-1","_type":"blog.post","title":"Allowed","body":[{"_type":"block","_key":"b1","children":[{"_type":"span","text":"public body"}]}]}"#,
        r#"{"_id":"post-2","_type":"blog.post","title":"Denied","body":[{"_type":"block","_key":"b2","children":[{"_type":"span","text":"secret body"}]}]}"#,
    ];
    let env = GrantGraphqlEnv::new(pool, &connect, docs).await;
    deploy_blog(&env.server, "d1", "default", &env.admin_token, false).await;

    env.create_role(
        "only-post-1",
        "Only Post 1",
        r#"[{"filter":"_id == \"post-1\"","permissions":["read"]}]"#,
    )
    .await;
    let token = env.session_for("u-raw", "only-post-1").await;

    let (status, body) = graphql_post(
        &env.server,
        EXEC_PATH,
        Some(&token),
        "{ allPost(sort: [{ _id: ASC }]) { _id bodyRaw } }",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "data": {
                "allPost": [
                    {
                        "_id": "post-1",
                        "bodyRaw": [{"_type": "block", "_key": "b1", "children": [{"_type": "span", "text": "public body"}]}]
                    }
                ]
            }
        })
    );
}
