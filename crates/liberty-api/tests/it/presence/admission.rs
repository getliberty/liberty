//! Pending-auth isolation, immediate close on unauthenticated invalid frames,
//! and rate limits on `presence_disconnect` and in-band re-`authorization`.

use std::time::Duration;

use http::StatusCode;
use liberty_core::{HttpLimits, PresenceLimits};
use liberty_wire::presence::{close_code, rpc_code};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{HOST, PresenceEnv, SOCKET_D1, WsClient};

#[sqlx::test(migrations = false)]
async fn unauthenticated_malformed_and_unknown_frames_close_immediately(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = PresenceLimits {
        auth_timeout: Duration::from_secs(10),
        ..PresenceLimits::DEFAULT
    };
    let env = PresenceEnv::new(pool, &connect, limits).await;

    let mut bad_json = WsClient::connect(&env.server, SOCKET_D1, None).await;
    bad_json.send_raw("{not valid json").await;
    let err = bad_json.recv_json().await;
    assert_eq!(err["error"]["code"], rpc_code::PARSE_ERROR);
    assert_eq!(
        bad_json.recv_close_code().await,
        Some(close_code::BAD_REQUEST)
    );

    let mut bad_method = WsClient::connect(&env.server, SOCKET_D1, None).await;
    bad_method.send_rpc("u1", "no_such_method", json!({})).await;
    let err = bad_method.recv_json().await;
    assert_eq!(err["error"]["code"], rpc_code::METHOD_NOT_FOUND);
    assert_eq!(
        bad_method.recv_close_code().await,
        Some(close_code::BAD_REQUEST)
    );
}

#[sqlx::test(migrations = false)]
async fn disconnect_and_reauthorization_are_rate_limited(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = PresenceLimits {
        announce_burst: 1,
        announce_per_second: 1,
        ..PresenceLimits::DEFAULT
    };
    let env = PresenceEnv::new(pool, &connect, limits).await;
    let alice_tok = env.session("u-alice", "editor").await;

    let mut s1 = WsClient::connect(&env.server, SOCKET_D1, Some(&alice_tok)).await;
    s1.send_rpc("d1", "presence_disconnect", json!({"session": "x"}))
        .await;
    assert!(s1.recv_json().await.get("error").is_none());
    s1.send_rpc("d2", "presence_disconnect", json!({"session": "y"}))
        .await;
    assert_eq!(
        s1.recv_json().await["error"]["code"],
        rpc_code::RATE_LIMITED
    );
    s1.close().await;

    let mut s2 = WsClient::connect(&env.server, SOCKET_D1, Some(&alice_tok)).await;
    s2.send_rpc(
        "r1",
        "authorization",
        json!({"authorization": format!("Bearer {alice_tok}")}),
    )
    .await;
    assert_eq!(s2.recv_json().await["result"], json!(true));
    s2.send_rpc(
        "r2",
        "authorization",
        json!({"authorization": format!("Bearer {alice_tok}")}),
    )
    .await;
    assert_eq!(
        s2.recv_json().await["error"]["code"],
        rpc_code::RATE_LIMITED
    );
    s2.close().await;
}

#[sqlx::test(migrations = false)]
async fn unauthenticated_pending_sockets_are_isolated_from_listener_slots(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let presence = PresenceLimits {
        max_pending_auth: 2,
        auth_timeout: Duration::from_secs(10),
        ..PresenceLimits::DEFAULT
    };
    let http = HttpLimits {
        max_listeners: 2,
        ..HttpLimits::DEFAULT
    };
    let env = PresenceEnv::with_http_limits(pool, &connect, presence, &http).await;
    let alice_tok = env.session("u-alice", "editor").await;

    let pending1 = WsClient::connect(&env.server, SOCKET_D1, None).await;
    let pending2 = WsClient::connect(&env.server, SOCKET_D1, None).await;

    assert_eq!(
        WsClient::try_connect(&env.server, HOST, SOCKET_D1, None, None)
            .await
            .err(),
        Some(StatusCode::SERVICE_UNAVAILABLE)
    );

    let authed1 = WsClient::connect(&env.server, SOCKET_D1, Some(&alice_tok)).await;
    let authed2 = WsClient::connect(&env.server, SOCKET_D1, Some(&alice_tok)).await;
    assert_eq!(
        WsClient::try_connect(&env.server, HOST, SOCKET_D1, Some(&alice_tok), None)
            .await
            .err(),
        Some(StatusCode::SERVICE_UNAVAILABLE)
    );

    authed1.close().await;
    authed2.close().await;
    pending1.close().await;
    pending2.close().await;
}

#[sqlx::test(migrations = false)]
async fn presence_websocket_releases_body_memory_after_upgrade(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let http = HttpLimits {
        body_memory: HttpLimits::body_memory_for(1_000),
        body_memory_per_client: HttpLimits::body_memory_for(1_000),
        ..HttpLimits::DEFAULT
    };
    let env = PresenceEnv::with_http_limits(pool, &connect, PresenceLimits::DEFAULT, &http).await;
    let alice_tok = env.session("u-alice", "editor").await;
    let big_path = format!("/v2022-06-30/socket/d1?tag={}", "a".repeat(800));

    // Keep an upgraded socket open with an 800-byte query string; BodyMemory
    // must be released before `on_upgrade` so a second 800-byte upgrade fits
    // inside the 1,000-byte pool.
    let ws1 = WsClient::connect(&env.server, &big_path, Some(&alice_tok)).await;
    let ws2 = WsClient::try_connect(&env.server, HOST, &big_path, Some(&alice_tok), None)
        .await
        .expect("second upgrade must not be shed by pinned BodyMemory");
    let ws3 = WsClient::try_connect(&env.server, HOST, &big_path, None, None)
        .await
        .expect("pending-auth upgrade must not be shed by pinned BodyMemory");

    ws3.close().await;
    ws2.close().await;
    ws1.close().await;
}
