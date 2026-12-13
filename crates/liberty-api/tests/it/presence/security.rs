//! Security and abuse-resistance matrix for Studio Live Presence:
//! unauthenticated RPC refusal, cookie rejection (Q6/SEC-5), auth timeout,
//! stranger/foreign-project/missing-dataset/no-read-role refusal, server-side
//! `userId` stamping, payload size cap, and GCRA rate limiting.

use std::time::Duration;

use http::StatusCode;
use liberty_core::PresenceLimits;
use liberty_store::NewProject;
use liberty_wire::presence::{close_code, rpc_code};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{HOST, PresenceEnv, SOCKET_D1, WsClient};
use crate::data::lake;
use crate::grants_write::fixture::{create_role, session_in};

#[sqlx::test(migrations = false)]
async fn unauthenticated_socket_refuses_presence_rpc_cookies_and_times_out(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = PresenceLimits {
        auth_timeout: Duration::from_millis(200),
        ..PresenceLimits::DEFAULT
    };
    let env = PresenceEnv::new(pool, &connect, limits).await;
    let alice_tok = env.session("u-alice", "editor").await;

    // 1. Unauthenticated socket calling `presence_subscribe` is refused with 4001 and closed.
    let mut ws = WsClient::connect(&env.server, SOCKET_D1, None).await;
    ws.send_rpc("s1", "presence_subscribe", json!({})).await;
    let err = ws.recv_json().await;
    assert_eq!(err["error"]["code"], rpc_code::UNAUTHORIZED);
    assert_eq!(ws.recv_close_code().await, Some(close_code::UNAUTHORIZED));

    // 2. Cookie-only upgrade (Q6 / SEC-5: cookies are NEVER credentials) remains unauthenticated.
    let mut cookie_ws = WsClient::try_connect(
        &env.server,
        HOST,
        SOCKET_D1,
        None,
        Some(&format!("sanitySession={alice_tok}")),
    )
    .await
    .unwrap();
    cookie_ws
        .send_rpc("s2", "presence_subscribe", json!({}))
        .await;
    let err = cookie_ws.recv_json().await;
    assert_eq!(err["error"]["code"], rpc_code::UNAUTHORIZED);
    assert_eq!(
        cookie_ws.recv_close_code().await,
        Some(close_code::UNAUTHORIZED)
    );

    // 3. Idle unauthenticated socket is closed automatically after `auth_timeout`.
    let mut idle_ws = WsClient::connect(&env.server, SOCKET_D1, None).await;
    assert_eq!(
        idle_ws.recv_close_code().await,
        Some(close_code::UNAUTHORIZED)
    );
}

#[sqlx::test(migrations = false)]
async fn rejects_stranger_foreign_project_missing_dataset_and_no_read_role(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = PresenceEnv::new(pool, &connect, PresenceLimits::DEFAULT).await;
    let alice_tok = env.session("u-alice", "editor").await;

    let p2: liberty_core::ProjectId = "p2".parse().unwrap();
    env.store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            p2.clone(),
            "P2".to_owned(),
        ))
        .await
        .unwrap();
    let stranger_tok = session_in(&env.store, &p2, "u-stranger", "editor").await;
    let foreign_tok = lake::issue(&env.store, "p2", "editor").await;

    create_role(&env.store, "no-read", "No Read", "[]").await;
    let no_read_tok = env.session("u-noread", "no-read").await;

    assert_eq!(
        WsClient::try_connect(&env.server, HOST, SOCKET_D1, Some(&stranger_tok), None)
            .await
            .err(),
        Some(StatusCode::FORBIDDEN)
    );
    assert_eq!(
        WsClient::try_connect(&env.server, HOST, SOCKET_D1, Some(&foreign_tok), None)
            .await
            .err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    assert_eq!(
        WsClient::try_connect(
            &env.server,
            HOST,
            "/v2022-06-30/socket/missing-ds",
            Some(&alice_tok),
            None
        )
        .await
        .err(),
        Some(StatusCode::NOT_FOUND)
    );
    assert_eq!(
        WsClient::try_connect(&env.server, HOST, SOCKET_D1, Some(&no_read_tok), None)
            .await
            .err(),
        Some(StatusCode::FORBIDDEN)
    );

    for (path, tok, expected_rpc, expected_close) in [
        (
            SOCKET_D1,
            stranger_tok.as_str(),
            rpc_code::UNAUTHORIZED,
            close_code::UNAUTHORIZED,
        ),
        (
            SOCKET_D1,
            foreign_tok.as_str(),
            rpc_code::UNAUTHORIZED,
            close_code::UNAUTHORIZED,
        ),
        (
            SOCKET_D1,
            no_read_tok.as_str(),
            rpc_code::UNAUTHORIZED,
            close_code::UNAUTHORIZED,
        ),
        (
            "/v2022-06-30/socket/missing-ds",
            alice_tok.as_str(),
            rpc_code::NOT_FOUND,
            close_code::NOT_FOUND,
        ),
    ] {
        let mut ws = WsClient::connect(&env.server, path, None).await;
        ws.send_rpc(
            "auth",
            "authorization",
            json!({"authorization": format!("Bearer {tok}")}),
        )
        .await;
        let err = ws.recv_json().await;
        assert_eq!(err["error"]["code"], expected_rpc, "path={path}");
        assert_eq!(ws.recv_close_code().await, Some(expected_close));
    }
}

#[sqlx::test(migrations = false)]
async fn server_stamps_user_id_and_enforces_size_and_rate_limits(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = PresenceLimits {
        max_event_bytes: 512,
        announce_burst: 2,
        announce_per_second: 1,
        ..PresenceLimits::DEFAULT
    };
    let env = PresenceEnv::new(pool, &connect, limits).await;
    let alice_tok = env.session("u-alice", "editor").await;
    let bob_tok = env.session("u-bob", "editor").await;

    let mut alice = WsClient::connect(&env.server, SOCKET_D1, Some(&alice_tok)).await;
    let mut bob = WsClient::connect(&env.server, SOCKET_D1, Some(&bob_tok)).await;
    bob.send_rpc("b-sub", "presence_subscribe", json!({})).await;
    assert!(bob.recv_json().await["result"].is_string());

    // Spoofed `i` / `userId` fields are ignored; server stamps `u-alice`.
    alice
        .send_rpc(
            "a-1",
            "presence_announce",
            json!({
                "i": "u-admin-spoof",
                "userId": "u-admin-spoof",
                "data": {"locations": [], "sessionId": "s-1", "i": "u-admin-spoof"}
            }),
        )
        .await;
    assert!(alice.recv_json().await.get("error").is_none());
    let received = bob.recv_json().await;
    assert_eq!(received["params"]["result"]["i"], "u-alice");

    // Oversized event payload (> max_event_bytes = 512) is rejected cleanly.
    alice
        .send_rpc(
            "a-big",
            "presence_announce",
            json!({
                "data": {
                    "locations": [{"pad": "x".repeat(600)}],
                    "sessionId": "s-1"
                }
            }),
        )
        .await;
    let big_err = alice.recv_json().await;
    assert_eq!(big_err["error"]["code"], rpc_code::INVALID_PARAMS);

    // Burst of 2 is now exhausted → 3rd announce is rate-limited (`RATE_LIMITED`).
    alice
        .send_rpc(
            "a-rl",
            "presence_announce",
            json!({"data": {"locations": [], "sessionId": "s-1"}}),
        )
        .await;
    let rl_err = alice.recv_json().await;
    assert_eq!(rl_err["error"]["code"], rpc_code::RATE_LIMITED);

    alice.close().await;
    bob.close().await;
}
