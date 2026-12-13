//! Regression test for M5-G2a audit blocker B1: `/data/listen` grant-boundary
//! sanitization (`previousRev`, `previous`, `result`, `mutations`, `effects`).

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{GrantEnv, HOST, WAIT, next_mutation, parse_sse};

#[sqlx::test]
async fn listen_grant_boundary_redacts_effects_mutations_and_previous_rev(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    env.create_role(
        "visible-b1",
        "Visible B1",
        r#"[{"filter":"visible == true","permissions":["read"]}]"#,
    )
    .await;
    let reader = env.session_for("u-b1", "visible-b1").await;
    let auth = format!("Bearer {reader}");
    let url = "/v2025-02-19/data/listen/d1?query=*&includeResult=true&includePreviousRevision=true&includeMutations=true&effectFormat=mendoza";
    let mut stream = env
        .server
        .open_stream(HOST, url, &[("authorization", &auth)])
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    let (welcome, _) = parse_sse(&stream.next_event(WAIT).await.unwrap());
    assert_eq!(welcome, "welcome");

    let (st, _) = env
        .post_json(
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            Some(&env.admin_token),
            &json!({"mutations":[{"create":{"_id":"b1-doc","_type":"post","visible":false,"secret":"TOP_SECRET_BEFORE"}}]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Denied -> Allowed (`appear`): omit `previousRev`, `"previous": null`,
    // synthesize create effect + `createOrReplace` mutation.
    let (st, _) = env
        .post_json(
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            Some(&env.admin_token),
            &json!({"mutations":[{"patch":{"id":"b1-doc","set":{"visible":true,"secret":"public_now"}}}]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let appear = next_mutation(&mut stream).await;
    let appear_raw = appear.to_string();
    assert_eq!(appear["transition"], json!("appear"));
    assert!(
        appear.get("previousRev").is_none(),
        "previousRev leaked: {appear_raw}"
    );
    assert_eq!(appear["previous"], Value::Null, "{appear_raw}");
    assert_eq!(appear["result"]["secret"], json!("public_now"));
    assert!(
        !appear_raw.contains("TOP_SECRET_BEFORE"),
        "secret leaked in appear: {appear_raw}"
    );
    assert!(
        appear["mutations"][0].get("createOrReplace").is_some(),
        "{appear_raw}"
    );
    assert!(appear["effects"].get("apply").is_some(), "{appear_raw}");

    // Allowed -> Denied (`disappear`): omit `result`, synthesize delete
    // effect + `delete` mutation.
    let (st, _) = env
        .post_json(
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            Some(&env.admin_token),
            &json!({"mutations":[{"patch":{"id":"b1-doc","set":{"visible":false,"secret":"TOP_SECRET_AFTER"}}}]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let disappear = next_mutation(&mut stream).await;
    let disappear_raw = disappear.to_string();
    assert_eq!(disappear["transition"], json!("disappear"));
    assert!(disappear.get("result").is_none(), "{disappear_raw}");
    assert_eq!(disappear["previous"]["secret"], json!("public_now"));
    assert!(
        !disappear_raw.contains("TOP_SECRET_AFTER"),
        "secret leaked in disappear: {disappear_raw}"
    );
    assert_eq!(
        disappear["mutations"],
        json!([{"delete": {"id": "b1-doc"}}])
    );
    assert_eq!(disappear["effects"]["apply"], json!([0, null]));
}
