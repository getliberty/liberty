//! GraphQL query execution tests: real Postgres documents, variables, nested
//! references, fragments, introspection, private dataset 401, M5 custom read
//! grants, and cost-limit 400 responses.

use http::StatusCode;
use liberty_core::{AclMode, DatasetScope, GraphqlLimits};
use liberty_store::DocumentBody;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{BLOG_DOCS, GrantGraphqlEnv, deploy_blog, graphql_post, send_json};
use crate::data::lake;

const EXEC_PATH: &str = "/v2023-08-01/graphql/d1/default";

#[sqlx::test]
async fn execute_query_against_dataset_read_path(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = lake::store(pool, &connect, BLOG_DOCS).await;
    let server = super::fixture::server(store).await;
    deploy_blog(&server, "d1", "default", "admin-token", false).await;

    // 1. Query with variables, nested reference dereference, alias, fragment, sort.
    let query = r"
        fragment AuthorFields on Author {
            name
            email
        }
        query GetPosts($minViews: Int!, $postId: ID!) {
            topPosts: allPost(where: { views: { gte: $minViews } }, sort: [{ views: DESC }]) {
                _id
                title
                views
                author {
                    ...AuthorFields
                }
            }
            single: Post(id: $postId) {
                _id
                title
            }
        }
    ";
    let vars = json!({"minViews": 10, "postId": "post-2"});
    let (status, body) = graphql_post(&server, EXEC_PATH, None, query, Some(vars)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "data": {
                "topPosts": [
                    {
                        "_id": "post-1",
                        "title": "First Post",
                        "views": 42,
                        "author": { "name": "Ada Lovelace", "email": "ada@example.test" }
                    },
                    {
                        "_id": "post-2",
                        "title": "Second Post",
                        "views": 10,
                        "author": { "name": "Grace Hopper", "email": "grace@example.test" }
                    }
                ],
                "single": {
                    "_id": "post-2",
                    "title": "Second Post"
                }
            }
        })
    );

    // 2. From v2025-02-19 default perspective is published; ?perspective=drafts overlays it.
    let draft_q = r#"{ Post(id: "post-1") { title views } }"#;
    let v2025 = "/v2025-02-19/graphql/d1/default";
    let (status, pub_body) = graphql_post(&server, v2025, Some("admin-token"), draft_q, None).await;
    assert_eq!(status, StatusCode::OK, "{pub_body}");
    assert_eq!(pub_body["data"]["Post"]["title"], "First Post");

    let (status, draft_body) = graphql_post(
        &server,
        &format!("{EXEC_PATH}?perspective=drafts"),
        Some("admin-token"),
        draft_q,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{draft_body}");
    assert_eq!(draft_body["data"]["Post"]["title"], "First Post (Draft)");
    assert_eq!(draft_body["data"]["Post"]["views"], 99);

    // 3. Pure introspection query executes cleanly.
    let (status, intro) = graphql_post(
        &server,
        EXEC_PATH,
        None,
        "{ __schema { queryType { name } } }",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{intro}");
    assert_eq!(intro["data"]["__schema"]["queryType"]["name"], "Query");

    // 4. GET execution works too.
    let get_res = send_json(
        &server,
        "GET",
        "/v1/graphql/d1/default?query=%7B%20allAuthor(sort%3A%20%5B%7B%20name%3A%20ASC%20%7D%5D)%20%7B%20name%20%7D%20%7D",
        None,
        None,
    )
    .await;
    assert_eq!(get_res.status, StatusCode::OK, "{:?}", get_res.body);
    assert_eq!(
        get_res.json(),
        json!({"data": {"allAuthor": [{"name": "Ada Lovelace"}, {"name": "Grace Hopper"}]}})
    );

    // 5. A repeated parameter is refused, as on the data endpoints.
    let path = "/v1/graphql/d1/default?query=%7B%20__typename%20%7D&query=%7B%20x%20%7D";
    let repeated = send_json(&server, "GET", path, None, None).await;
    assert_eq!(
        repeated.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        repeated.body
    );
    assert_eq!(
        repeated.json(),
        json!({"error": {"type": "validationError", "description": "query can only occur once"}})
    );
}

#[sqlx::test]
async fn private_dataset_needs_token(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = lake::store(pool, &connect, &[]).await;
    let priv_scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "priv".parse().unwrap(),
    };
    lake::dataset_in(&store, &priv_scope, AclMode::Private).await;
    let handle = store.dataset(&priv_scope).await.unwrap();
    let docs: Vec<Result<_, std::convert::Infallible>> = BLOG_DOCS
        .iter()
        .map(|text| Ok(DocumentBody::from_json((*text).to_owned()).unwrap()))
        .collect();
    store.import(&handle, docs, "seed").await.unwrap();

    let server = super::fixture::server(store).await;
    deploy_blog(&server, "priv", "default", "admin-token", false).await;

    let priv_exec = "/v2023-08-01/graphql/priv/default";

    // Anonymous query -> 401.
    let (status, _) = graphql_post(&server, priv_exec, None, "{ allPost { _id } }", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Anonymous introspection -> 401 (never leaks private schema).
    let (status, _) = graphql_post(
        &server,
        priv_exec,
        None,
        "{ __schema { queryType { name } } }",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Anonymous HEAD -> 401.
    let head = send_json(&server, "HEAD", priv_exec, None, None).await;
    assert_eq!(head.status, StatusCode::UNAUTHORIZED);

    // Valid token -> 200 (v2023-08-01 defaults to `raw`: `graphql-url-params.json`).
    let (status, body) = graphql_post(
        &server,
        priv_exec,
        Some("admin-token"),
        "{ allPost(sort: [{ _id: ASC }]) { _id title } }",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["data"]["allPost"],
        json!([
            {"_id": "drafts.post-1", "title": "First Post (Draft)"},
            {"_id": "post-1", "title": "First Post"},
            {"_id": "post-2", "title": "Second Post"}
        ])
    );
}

#[sqlx::test]
async fn grants_apply_to_graphql_reads(pool: PgPoolOptions, connect: PgConnectOptions) {
    let docs = &[
        r#"{"_id":"author-1","_type":"author","name":"Public Author"}"#,
        r#"{"_id":"author-2","_type":"author","name":"Restricted Author"}"#,
        r#"{"_id":"post-1","_type":"blog.post","title":"Post With Visible Author","author":{"_type":"reference","_ref":"author-1"}}"#,
        r#"{"_id":"post-2","_type":"blog.post","title":"Post With Hidden Author","author":{"_type":"reference","_ref":"author-2"}}"#,
        r#"{"_id":"post-3","_type":"blog.post","title":"Hidden Post","author":{"_type":"reference","_ref":"author-1"}}"#,
    ];
    let env = GrantGraphqlEnv::new(pool, &connect, docs).await;
    deploy_blog(&env.server, "d1", "default", &env.admin_token, false).await;

    // Custom role: can read post-1, post-2, and author-1, but NOT post-3 or author-2.
    env.create_role(
        "scoped-reader",
        "Scoped Reader",
        r#"[{"filter":"_id in [\"post-1\", \"post-2\", \"author-1\"]","permissions":["read"]}]"#,
    )
    .await;
    let token = env.session_for("u-graphql", "scoped-reader").await;

    let (status, body) = graphql_post(
        &env.server,
        EXEC_PATH,
        Some(&token),
        "{ allPost(sort: [{ _id: ASC }]) { _id title author { _id name } } }",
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
                        "title": "Post With Visible Author",
                        "author": { "_id": "author-1", "name": "Public Author" }
                    },
                    {
                        "_id": "post-2",
                        "title": "Post With Hidden Author",
                        "author": null
                    }
                ]
            }
        })
    );
}

#[sqlx::test]
async fn query_cost_limit_is_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = lake::store(pool, &connect, BLOG_DOCS).await;
    let tight = GraphqlLimits {
        max_depth: 2,
        max_aliases: 2,
        max_selections: 6,
        max_query_bytes: 512,
        ..GraphqlLimits::DEFAULT
    };
    let server =
        lake::server_with(store, |b| super::fixture::managed(b).graphql_limits(tight)).await;
    deploy_blog(&server, "d1", "default", "admin-token", false).await;

    // 1. Depth exceeded (depth 3 > 2).
    let deep = "{ allPost { author { name } } }";
    let (status, body) = graphql_post(&server, EXEC_PATH, None, deep, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_has_graphql_error(&body, "depth");

    // 2. Too many aliases (3 > 2, while total selections = 6 <= 6).
    let aliases = "{ a: allPost { _id } b: allPost { _id } c: allPost { _id } }";
    let (status, body) = graphql_post(&server, EXEC_PATH, None, aliases, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_has_graphql_error(&body, "alias");

    // 3. Too many selections (7 > 6, zero aliases).
    let wide = "{ allPost { _id _type title views rating summary } }";
    let (status, body) = graphql_post(&server, EXEC_PATH, None, wide, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_has_graphql_error(&body, "selection");

    // 4. Query too large (> 512 bytes).
    let huge = format!("{{ allPost {{ {} _id }} }}", " ".repeat(600));
    let (status, body) = graphql_post(&server, EXEC_PATH, None, &huge, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_has_graphql_error(&body, "limit");
}

fn assert_has_graphql_error(body: &Value, expected_substring: &str) {
    let errors = body["errors"]
        .as_array()
        .unwrap_or_else(|| panic!("expected GraphQL errors array, got {body}"));
    assert!(!errors.is_empty(), "errors array must be non-empty: {body}");
    let msg = errors[0]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("expected error message string, got {body}"));
    assert!(
        msg.to_ascii_lowercase().contains(expected_substring),
        "expected {expected_substring:?} in {msg:?}"
    );
}
