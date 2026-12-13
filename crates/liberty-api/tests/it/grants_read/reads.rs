//! Query and `/data/doc` read-grant enforcement tests (M5-G2a).

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{GrantEnv, result_ids};

#[sqlx::test]
async fn query_hides_documents_outside_read_grant(pool: PgPoolOptions, connect: PgConnectOptions) {
    let docs = [
        r#"{"_id":"post-1","_type":"post","title":"Public Post","author":{"_ref":"u-alice"},"tags":["open"]}"#,
        r#"{"_id":"drafts.post-1","_type":"post","title":"Secret Draft","author":{"_ref":"u-bob"},"tags":["hidden"]}"#,
        r#"{"_id":"post-2","_type":"post","title":"Bob Post","author":{"_ref":"u-bob"},"tags":["open"]}"#,
        r#"{"_id":"u-bob","_type":"author","name":"Bob Secret"}"#,
        r#"{"_id":"secret-1","_type":"secret","title":"Top Secret"}"#,
    ];
    let env = GrantEnv::new(pool, &connect, &docs).await;

    // 1. Exact pushable grant using `$identity`.
    env.create_role(
        "own-posts",
        "Own Posts",
        r#"[{"filter":"_type == \"post\" && author._ref == $identity","permissions":["read"]}]"#,
    )
    .await;
    let alice = env.session_for("u-alice", "own-posts").await;

    // Under `raw`, Alice sees only `post-1`.
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/query/d1?query=*%7Corder(_id)&perspective=raw",
            Some(&alice),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(result_ids(&body), ["post-1"]);

    // Under `drafts` overlay, Bob's ungranted `drafts.post-1` must NOT hide Alice's `post-1`.
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/query/d1?query=*%7Corder(_id)&perspective=drafts",
            Some(&alice),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(result_ids(&body), ["post-1"]);
    assert_eq!(body["result"][0]["title"], json!("Public Post"));

    // Dereference (`->`) must not leak ungranted target documents.
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/query/d1?query=*%5B_type==%22post%22%5D%7B_id,%22name%22:author-%3Ename%7D&perspective=raw",
            Some(&alice),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"], json!([{"_id": "post-1", "name": null}]));

    // 2. Non-pushable (residual) grant: `"open" in tags`.
    env.create_role(
        "tagged-open",
        "Tagged Open",
        r#"[{"filter":"\"open\" in tags","permissions":["read"]}]"#,
    )
    .await;
    let carol = env.session_for("u-carol", "tagged-open").await;
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/query/d1?query=*%7Corder(_id)&perspective=drafts",
            Some(&carol),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(result_ids(&body), ["post-1", "post-2"]);
    assert_eq!(body["result"][0]["title"], json!("Public Post"));
}

#[sqlx::test]
async fn doc_endpoint_omits_ungranted_ids(pool: PgPoolOptions, connect: PgConnectOptions) {
    let docs = [
        r#"{"_id":"post-1","_type":"post","title":"Allowed"}"#,
        r#"{"_id":"drafts.post-1","_type":"secret","title":"Hidden Draft"}"#,
        r#"{"_id":"secret-1","_type":"secret","title":"Hidden"}"#,
    ];
    let env = GrantEnv::new(pool, &connect, &docs).await;
    env.create_role(
        "posts-only",
        "Posts Only",
        r#"[{"filter":"_type == \"post\"","permissions":["read"]}]"#,
    )
    .await;
    let reader = env.session_for("u-reader", "posts-only").await;

    let path = "/v2025-02-19/data/doc/d1/post-1,secret-1,missing-1?includeAllVersions=true";
    let (status, body) = env.get_json(path, Some(&reader)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let returned_ids: Vec<&str> = body["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["_id"].as_str().unwrap())
        .collect();
    // `drafts.post-1` has `_type: "secret"`, so `includeAllVersions` must omit it too.
    assert_eq!(returned_ids, ["post-1"]);

    // `secret-1` and `missing-1` MUST be omitted identically (never revealing existence).
    let omitted: Vec<(&str, &str)> = body["omitted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| (o["id"].as_str().unwrap(), o["reason"].as_str().unwrap()))
        .collect();
    assert_eq!(
        omitted,
        [("secret-1", "existence"), ("missing-1", "existence")],
        "ungranted doc must be indistinguishable from missing doc: {body}"
    );
    assert_eq!(
        body["omitted"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["id"] == Value::String("drafts.post-1".into())),
        None
    );

    // A metadata-only read must not reveal hidden IDs through different omissions.
    let (status, metadata) = env
        .get_json(&format!("{path}&excludeContent=true"), Some(&reader))
        .await;
    assert_eq!(status, StatusCode::OK, "{metadata}");
    assert_eq!(metadata.get("documents"), Some(&Value::Null));
    assert_eq!(metadata["omitted"], body["omitted"]);
}

#[sqlx::test]
async fn query_context_uses_the_authenticated_project_and_dataset(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    let reader = env.session_for("u-reader", "viewer").await;
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/query/d1?query=[identity(),sanity::projectId(),sanity::dataset()]&explain=true",
            Some(&reader),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"], json!(["u-reader", "p1", "d1"]));
    assert!(body.get("explain").is_none(), "{body}");
}

async fn authorized_ids(env: &GrantEnv, token: &str, allowed: &[&str]) {
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/query/d1?query=*%7Corder(_id)",
            Some(token),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(result_ids(&body), allowed);
    let (status, docs) = env
        .get_json("/v2025-02-19/data/doc/d1/a,b,split", Some(token))
        .await;
    assert_eq!(status, StatusCode::OK, "{docs}");
    let ids = docs["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|doc| doc["_id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, allowed);
}

#[sqlx::test]
async fn shared_filter_plans_rebind_both_identity_forms_and_live_permissions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [
        r#"{"_id":"a","_type":"post","owner":"alice","reviewer":"alice"}"#,
        r#"{"_id":"b","_type":"post","owner":"bob","reviewer":"bob"}"#,
        r#"{"_id":"split","_type":"post","owner":"alice","reviewer":"bob"}"#,
    ];
    let env = GrantEnv::new(pool, &connect, &docs).await;
    let set = async |permission: &str| {
        let grants = json!([{
            "filter": "owner == $identity && reviewer == identity()",
            "permissions":[permission]
        }]);
        env.create_role("desk", "Desk", &grants.to_string()).await;
    };
    set("read").await;
    let alice = env.session_for("alice", "desk").await;
    let bob = env.session_for("bob", "desk").await;
    authorized_ids(&env, &alice, &["a"]).await;
    tokio::join!(
        authorized_ids(&env, &bob, &["b"]),
        authorized_ids(&env, &alice, &["a"]),
    );
    set("update").await;
    tokio::join!(
        authorized_ids(&env, &bob, &[]),
        authorized_ids(&env, &alice, &[]),
    );
}

/// One query text, compiled once per project and kept (`QueryCache`), runs
/// for callers of that project with different grants and parameters: each sees only what
/// its own grants allow, with its own parameters and identity, also when
/// the requests interleave. Grants reach the document source, never the
/// compiled query.
#[sqlx::test]
async fn one_compiled_query_serves_callers_with_different_grants(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [
        r#"{"_id":"a","_type":"post","owner":"alice","tags":["open"]}"#,
        r#"{"_id":"b","_type":"post","owner":"bob","tags":["closed"]}"#,
        r#"{"_id":"c","_type":"page","owner":"bob","tags":["open"]}"#,
    ];
    let env = GrantEnv::new(pool, &connect, &docs).await;
    env.create_role(
        "own",
        "Own",
        r#"[{"filter":"owner == $identity","permissions":["read"]}]"#,
    )
    .await;
    env.create_role(
        "open",
        "Open",
        r#"[{"filter":"\"open\" in tags","permissions":["read"]}]"#,
    )
    .await;
    let alice = env.session_for("alice", "own").await;
    let bob = env.session_for("bob", "own").await;
    let reader = env.session_for("reader", "open").await;
    // `*[_type in $types] | order(_id)` with `$types` given per request.
    let ids = async |token: &str, types: &str, expected: &[&str]| {
        let path = format!(
            "/v2025-02-19/data/query/d1?query=*%5B_type%20in%20%24types%5D%7Corder(_id)&%24types={types}"
        );
        let (status, body) = env.get_json(&path, Some(token)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(result_ids(&body), expected, "{types}");
    };
    let all = "%5B%22post%22,%22page%22%5D";
    let posts = "%5B%22post%22%5D";
    ids(&alice, all, &["a"]).await;
    tokio::join!(
        ids(&bob, all, &["b", "c"]),
        ids(&reader, all, &["a", "c"]),
        ids(&alice, posts, &["a"]),
        ids(&bob, posts, &["b"]),
        ids(&reader, posts, &["a"]),
    );
}
