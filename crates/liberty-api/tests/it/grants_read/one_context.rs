//! One caller, one answer: the facts an evaluation binds (`identity()`,
//! `sanity::projectId()`, `sanity::dataset()`, parameters) are the same in
//! a query, a listener's filter, a mutation's selection and a read grant
//! (decision `2026-12-18-one-evaluation-context`).

use std::time::Duration;

use http::StatusCode;
use liberty_core::{AclMode, DatasetScope};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{GrantEnv, HOST, WAIT, next_mutation, parse_sse, result_ids};

/// What every surface is asked: true only when it binds what the query
/// binds for the same caller.
const BOUND: &str = "identity() == $i && sanity::projectId() == $p \
                     && sanity::dataset() == $d && $x == 1";

/// The facts a query binds for the caller holding `token`.
async fn query_facts(env: &GrantEnv, token: &str) -> Value {
    let body = json!({
        "query": r#"{"i": identity(), "p": sanity::projectId(), "d": sanity::dataset(), "x": $x}"#,
        "params": {"x": 1},
    });
    let (status, answer) = env
        .post_json("/v2025-02-19/data/query/d1", Some(token), &body)
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["result"].clone()
}

/// A listen or query URL for `query` with the facts as parameters.
fn with_params(path: &str, query: &str, facts: &Value) -> String {
    let mut url = form_urlencoded::Serializer::new(String::new());
    url.append_pair("query", query);
    for name in ["i", "p", "d", "x"] {
        url.append_pair(&format!("${name}"), &facts[name].to_string());
    }
    format!("{path}?{}", url.finish())
}

#[sqlx::test]
async fn every_surface_binds_what_the_query_binds(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    env.create_role(
        "ctx-owner",
        "Context Owner",
        r#"[{"filter":"_type == \"ctx\" && owner == identity()","permissions":["read","update"]}]"#,
    )
    .await;
    let token = env.session_for("u-ctx", "ctx-owner").await;
    let facts = query_facts(&env, &token).await;
    assert_eq!(facts, json!({"i": "u-ctx", "p": "p1", "d": "d1", "x": 1}));

    let selection = format!("*[_type == \"ctx\" && {BOUND}]");
    let url = with_params("/v2025-02-19/data/listen/d1", &selection, &facts);
    let auth = format!("Bearer {token}");
    let mut stream = env
        .server
        .open_stream(HOST, &url, &[("authorization", &auth)])
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    let (welcome, _) = parse_sse(&stream.next_event(WAIT).await.unwrap());
    assert_eq!(welcome, "welcome");

    // A read grant: `owner == identity()` lets the caller see its document.
    let create =
        json!({"mutations": [{"create": {"_id": "ctx-1", "_type": "ctx", "owner": "u-ctx"}}]});
    let (status, _) = env
        .post_json(
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            Some(&env.admin_token),
            &create,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    // A listener's filter.
    let event = next_mutation(&mut stream).await;
    assert_eq!(event["documentId"], "ctx-1", "{event}");

    // A mutation's selection.
    let patch = json!({
        "mutations": [{"patch": {"query": selection, "params": facts, "set": {"seen": true}}}],
    });
    let (status, answer) = env
        .post_json(
            "/v2025-02-19/data/mutate/d1?visibility=sync&returnIds=true",
            Some(&token),
            &patch,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["results"][0]["id"], "ctx-1", "{answer}");
}

#[sqlx::test]
async fn grant_filters_bind_dataset_and_project_scope(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    let d2 = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d2".parse().unwrap(),
    };
    env.store
        .catalog()
        .create_dataset(&d2, AclMode::Private, None, "admin")
        .await
        .unwrap();

    // Seed one post in d1 and one in d2 via admin and wait for the sequencer.
    for (ds, tx_id) in [("d1", "ctx-d1-tx1"), ("d2", "ctx-d2-tx1")] {
        let seed = json!({
            "transactionId": tx_id,
            "mutations": [{"create": {"_id": "post-1", "_type": "post", "title": ds}}]
        });
        let (status, body) = env
            .post_json(
                &format!("/v2025-02-19/data/mutate/{ds}?visibility=sync"),
                Some(&env.admin_token),
                &seed,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{ds}: {body}");
        let scope = DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: ds.parse().unwrap(),
        };
        let handle = env.store.dataset(&scope).await.unwrap();
        let txn = tx_id.parse().unwrap();
        let mut sequenced = false;
        for _ in 0..100 {
            if env.store.seq_of(&handle, &txn).await.unwrap().is_some() {
                sequenced = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(sequenced, "transaction {tx_id} in {ds} was not sequenced");
    }

    env.create_role(
        "d1-only",
        "D1 Only",
        r#"[{"filter":"_type == \"post\" && sanity::projectId() == \"p1\" && sanity::dataset() == \"d1\"","permissions":["read","history","create","update"]}]"#,
    )
    .await;
    let d1_token = env.session_for("u-d1", "d1-only").await;

    env.create_role(
        "other-project",
        "Other Project",
        r#"[{"filter":"_type == \"post\" && sanity::projectId() == \"p9\" && sanity::dataset() == \"d1\"","permissions":["read","history","create","update"]}]"#,
    )
    .await;
    let other_token = env.session_for("u-other", "other-project").await;

    let cases: &[(&str, &str, &str, &str, bool)] = &[
        ("matching dataset d1", "d1", "ctx-d1-tx1", &d1_token, true),
        ("other dataset d2", "d2", "ctx-d2-tx1", &d1_token, false),
        ("other project id", "d1", "ctx-d1-tx1", &other_token, false),
    ];

    for &(label, ds, tx_id, token, allowed) in cases {
        let expected_ids: Vec<&str> = if allowed { vec!["post-1"] } else { vec![] };

        // 1. Read (/data/query).
        let (status, body) = env
            .get_json(
                &format!("/v2025-02-19/data/query/{ds}?query=*%7Corder(_id)"),
                Some(token),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{label}: {body}");
        assert_eq!(result_ids(&body), expected_ids, "query: {label}");

        // 2. History (/data/history/{ds}/documents & transactions).
        let (status, body) = env
            .get_json(
                &format!("/v2025-02-19/data/history/{ds}/documents/post-1?revision={tx_id}"),
                Some(token),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "history doc {label}: {body}");
        let doc_ids: Vec<&str> = body["documents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["_id"].as_str().unwrap())
            .collect();
        assert_eq!(doc_ids, expected_ids, "history doc: {label}");

        let auth = format!("Bearer {token}");
        let resp = env
            .server
            .send(
                "GET",
                HOST,
                &format!("/v2025-02-19/data/history/{ds}/transactions/post-1?excludeContent=true"),
                &[("authorization", &auth)],
                "",
            )
            .await;
        let text = String::from_utf8(resp.body.to_vec()).unwrap();
        assert_eq!(resp.status, StatusCode::OK, "history tx {label}: {text}");
        let tx_count = text.lines().filter(|l| !l.trim().is_empty()).count();
        assert_eq!(tx_count, usize::from(allowed), "history tx: {label}");

        // 3. Write (/data/mutate).
        let create_new = json!({"mutations": [{"create": {"_id": "post-2", "_type": "post"}}]});
        let (status, body) = env
            .post_json(
                &format!("/v2025-02-19/data/mutate/{ds}?visibility=sync"),
                Some(token),
                &create_new,
            )
            .await;
        let expected_status = if allowed {
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        };
        assert_eq!(status, expected_status, "write {label}: {body}");
    }
}
