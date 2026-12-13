//! Listen and history read-grant enforcement tests (M5-G2a).

use std::time::Duration;

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{GrantEnv, HOST, WAIT, next_mutation, parse_sse};

#[sqlx::test]
async fn listen_respects_read_grant(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    env.create_role(
        "visible-only",
        "Visible Only",
        r#"[{"filter":"visible == true","permissions":["read"]}]"#,
    )
    .await;
    let reader = env.session_for("u-listen", "visible-only").await;
    let auth_header = format!("Bearer {reader}");

    let mut stream = env
        .server
        .open_stream(
            HOST,
            "/v2025-02-19/data/listen/d1?query=*&includeResult=true&includePreviousRevision=true",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    let (welcome, _) = parse_sse(&stream.next_event(WAIT).await.unwrap());
    assert_eq!(welcome, "welcome");

    // 1. Create a hidden doc AND a visible doc in one transaction.
    let (status, _) = env
        .post_json(
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            Some(&env.admin_token),
            &json!({"mutations": [
                {"create": {"_id": "hidden-1", "_type": "post", "visible": false, "secret": "classified"}},
                {"create": {"_id": "shown-1", "_type": "post", "visible": true, "title": "hello"}}
            ]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let ev = next_mutation(&mut stream).await;
    assert_eq!(ev["documentId"], json!("shown-1"));
    assert_eq!(ev["transition"], json!("appear"));
    assert_eq!(ev["transactionTotalEvents"], json!(1));

    // 2. Flip `hidden-1` to `visible: true`: must emit `appear` with `"previous": null`
    //    (NEVER leaking the previous ungranted `"secret": "classified"` body!).
    let (status, _) = env
        .post_json(
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            Some(&env.admin_token),
            &json!({"mutations": [
                {"patch": {"id": "hidden-1", "set": {"visible": true, "secret": "redacted"}}}
            ]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let ev = next_mutation(&mut stream).await;
    assert_eq!(ev["documentId"], json!("hidden-1"));
    assert_eq!(ev["transition"], json!("appear"));
    assert_eq!(
        ev["previous"],
        Value::Null,
        "ungranted previous revision must never leak: {ev}"
    );
    assert_eq!(ev["result"]["secret"], json!("redacted"));

    // 3. Flip `shown-1` to `visible: false`: must emit `disappear` with NO `result`.
    let (status, _) = env
        .post_json(
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            Some(&env.admin_token),
            &json!({"mutations": [
                {"patch": {"id": "shown-1", "set": {"visible": false, "title": "secret-now"}}}
            ]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let ev = next_mutation(&mut stream).await;
    assert_eq!(ev["documentId"], json!("shown-1"));
    assert_eq!(ev["transition"], json!("disappear"));
    assert!(
        ev.get("result").is_none(),
        "ungranted after revision must not appear in disappear event: {ev}"
    );
}

#[sqlx::test]
async fn history_respects_read_grant(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    let (status, _) = env
        .post_json(
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            Some(&env.admin_token),
            &json!({
                "transactionId": "tx1",
                "mutations": [
                    {"create": {"_id": "post-1", "_type": "post", "title": "v1"}},
                    {"create": {"_id": "secret-1", "_type": "secret", "title": "top-secret"}}
                ]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // Wait for sequencer so history log has `tx1`.
    for _ in 0..50 {
        let (st, body) = env
            .get_json(
                "/v2025-02-19/data/history/d1/documents/post-1?revision=tx1",
                Some(&env.admin_token),
            )
            .await;
        if st == StatusCode::OK && !body["documents"].as_array().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    env.create_role(
        "post-history",
        "Post History",
        r#"[{"filter":"_type == \"post\"","permissions":["read","history"]}]"#,
    )
    .await;
    env.create_role(
        "post-no-history",
        "Post No History",
        r#"[{"filter":"_type == \"post\"","permissions":["read"]}]"#,
    )
    .await;
    let reader = env.session_for("u-hist", "post-history").await;
    let no_hist = env.session_for("u-nohist", "post-no-history").await;

    // Role without `history` permission gets 403.
    let (status, _) = env
        .get_json(
            "/v2025-02-19/data/history/d1/documents/post-1?revision=tx1",
            Some(&no_hist),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 1. History documents endpoint hides `secret-1`, returns only `post-1`.
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/history/d1/documents/post-1,secret-1?revision=tx1",
            Some(&reader),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let doc_ids: Vec<&str> = body["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["_id"].as_str().unwrap())
        .collect();
    assert_eq!(doc_ids, ["post-1"]);

    // 2. History transactions endpoint filters `documentIDs`, `effects`, and `mutations`.
    let (status, text) = env
        .get_text(
            "/v2025-02-19/data/history/d1/transactions?excludeContent=true&excludeMutations=false",
            Some(&reader),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let lines: Vec<Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert_eq!(lines[0]["documentIDs"], json!(["post-1"]));
    assert!(lines[0]["effects"].get("secret-1").is_none(), "{text}");
    assert!(!text.contains("top-secret"), "{text}");

    // 3. History events endpoint hides events of `secret-1` (identical to a missing doc)
    //    and returns events of `post-1`.
    let (status, secret_events) = env
        .get_json(
            "/v2025-02-19/data/history/d1/events/documents/secret-1",
            Some(&reader),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{secret_events}");
    // An ungranted id reads like one that never existed (fixture `history-events`).
    assert_eq!(secret_events["events"], json!({}));

    let (status, missing_events) = env
        .get_json(
            "/v2025-02-19/data/history/d1/events/documents/missing-1",
            Some(&reader),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{missing_events}");
    assert_eq!(missing_events["events"], json!({}));

    let (status, post_events) = env
        .get_json(
            "/v2025-02-19/data/history/d1/events/documents/post-1",
            Some(&reader),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{post_events}");
    assert!(
        !post_events["events"]["post-1"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{post_events}"
    );
}
