//! Slow-reader denial-of-service, unauthenticated ping flood, shutdown preemption (H2),
//! and fair select scheduling under room event bursts (M6).

use std::time::{Duration, Instant};

use liberty_api::GateKind;
use liberty_core::{DatasetScope, HttpLimits, PresenceLimits};
use liberty_wire::presence::{PresenceEvent, StatePayload, close_code};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::fixture::{PresenceEnv, SOCKET_D1, WsClient};

fn d1_scope() -> DatasetScope {
    DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    }
}

fn listeners_in_use(env: &PresenceEnv) -> usize {
    env.gates
        .snapshots()
        .into_iter()
        .find(|s| s.gate == GateKind::Listeners)
        .unwrap()
        .in_use
}

async fn wait_until_listeners_zero(env: &PresenceEnv, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if listeners_in_use(env) == 0 && env.presence.stats().active_sockets == 0 {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    listeners_in_use(env) == 0 && env.presence.stats().active_sockets == 0
}

#[sqlx::test(migrations = false)]
async fn unauthenticated_ping_receives_no_pong_and_times_out_at_auth_timeout(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = PresenceLimits {
        auth_timeout: Duration::from_millis(250),
        ..PresenceLimits::DEFAULT
    };
    let env = PresenceEnv::new(pool, &connect, limits).await;

    // 1. Unauthenticated Ping must receive NO Pong and close cleanly (cannot
    //    pin `presence_pending_auth` via ping-flood backpressure).
    let mut ping_ws = WsClient::connect(&env.server, SOCKET_D1, None).await;
    let started = Instant::now();
    ping_ws.send_ping(b"flood").await;
    let mut saw_pong = false;
    loop {
        match ping_ws.next_frame(Duration::from_secs(2)).await {
            Some(Ok(WsMessage::Pong(_))) => saw_pong = true,
            Some(Ok(WsMessage::Close(_)) | Err(_)) | None => break,
            Some(Ok(_)) => {}
        }
    }
    assert!(
        !saw_pong,
        "unauthenticated socket must NOT reply with Pong to client Ping frames"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "unauthenticated ping socket took too long to close: {:?}",
        started.elapsed()
    );

    // 2. Unauthenticated socket sending Pong frames still times out at `auth_timeout`.
    let mut pong_ws = WsClient::connect(&env.server, SOCKET_D1, None).await;
    let started = Instant::now();
    assert_eq!(
        pong_ws.recv_close_code().await,
        Some(close_code::UNAUTHORIZED)
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "auth_timeout took too long: {:?}",
        started.elapsed()
    );
}

#[sqlx::test(migrations = false)]
async fn stalled_peer_write_timeout_releases_listener_slot(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = PresenceLimits {
        ping_interval: Duration::from_millis(200),
        idle_timeout: Duration::from_millis(500),
        subscriber_queue: 512,
        ..PresenceLimits::DEFAULT
    };
    let http = HttpLimits {
        max_listeners: 1,
        ..HttpLimits::DEFAULT
    };
    let env = PresenceEnv::with_http_limits(pool, &connect, limits, &http).await;
    let alice_tok = env.session("u-alice", "editor").await;

    let mut stalled =
        WsClient::connect_small_recv_buf(&env.server, SOCKET_D1, Some(&alice_tok), 4096).await;
    stalled
        .send_rpc("sub", "presence_subscribe", json!({}))
        .await;
    assert!(stalled.recv_json().await["result"].is_string());
    assert_eq!(listeners_in_use(&env), 1);

    // Stop reading from `stalled` and burst 400 × 5 KiB (~2 MiB) events into
    // the room so the server immediately fills the TCP send buffer and blocks
    // inside `socket.send(...)` before `idle_timeout` can fire.
    let scope = d1_scope();
    let payload = "x".repeat(5_000);
    let events: Vec<PresenceEvent> = (0..400)
        .map(|seq| PresenceEvent::State {
            i: "u-flood".into(),
            m: StatePayload {
                session_id: format!("s-{seq}"),
                locations: vec![json!({"pad": payload})],
            },
        })
        .collect();
    futures_util::future::try_join_all(events.iter().map(|ev| env.presence.publish(&scope, ev)))
        .await
        .unwrap();

    assert!(
        wait_until_listeners_zero(&env, Duration::from_secs(2)).await,
        "stalled peer must be evicted by write timeout and release its ListenerSlot"
    );
    drop(stalled);
}

#[sqlx::test(migrations = false)]
async fn shutdown_preempts_stalled_presence_send_immediately(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = PresenceLimits {
        ping_interval: Duration::from_secs(20),
        idle_timeout: Duration::from_secs(60),
        subscriber_queue: 512,
        ..PresenceLimits::DEFAULT
    };
    let env = PresenceEnv::new(pool, &connect, limits).await;
    let alice_tok = env.session("u-alice", "editor").await;

    let mut stalled =
        WsClient::connect_small_recv_buf(&env.server, SOCKET_D1, Some(&alice_tok), 4096).await;
    stalled
        .send_rpc("sub", "presence_subscribe", json!({}))
        .await;
    assert!(stalled.recv_json().await["result"].is_string());

    // Fill the TCP send buffer so the server's `socket.send(...)` is stalled.
    let scope = d1_scope();
    let payload = "y".repeat(5_000);
    for seq in 0..400 {
        let ev = PresenceEvent::State {
            i: "u-flood".into(),
            m: StatePayload {
                session_id: format!("s-{seq}"),
                locations: vec![json!({"pad": payload})],
            },
        };
        env.presence.publish(&scope, &ev).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    let shutdown_at = Instant::now();
    env.presence.shutdown();
    assert!(
        wait_until_listeners_zero(&env, Duration::from_secs(1)).await,
        "shutdown must preempt a stalled send well before the 5s write timeout"
    );
    assert!(
        shutdown_at.elapsed() < Duration::from_secs(1),
        "shutdown took {:?}",
        shutdown_at.elapsed()
    );
    drop(stalled);
}

#[sqlx::test(migrations = false)]
async fn fair_polling_does_not_starve_client_rpc_under_room_event_burst(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = PresenceLimits {
        subscriber_queue: 512,
        ..PresenceLimits::DEFAULT
    };
    let env = PresenceEnv::new(pool, &connect, limits).await;
    let alice_tok = env.session("u-alice", "editor").await;

    let mut alice = WsClient::connect(&env.server, SOCKET_D1, Some(&alice_tok)).await;
    alice.send_rpc("sub", "presence_subscribe", json!({})).await;
    let sub_id = alice.recv_json().await["result"]
        .as_str()
        .unwrap()
        .to_owned();

    // Queue a burst of 200 room events in one wave while sending an unsubscribe
    // RPC concurrently. With `biased;` select, every queued room event drains
    // before the RPC is ever polled; with fair select, the RPC is processed
    // early and cuts off the rest of the burst.
    let scope = d1_scope();
    let burst = 200usize;
    let pad = "z".repeat(1_024);
    let events: Vec<PresenceEvent> = (0..burst)
        .map(|seq| PresenceEvent::State {
            i: "u-burst".into(),
            m: StatePayload {
                session_id: format!("b-{seq}"),
                locations: vec![json!({"pad": pad})],
            },
        })
        .collect();
    let publish_all = futures_util::future::try_join_all(
        events.iter().map(|ev| env.presence.publish(&scope, ev)),
    );
    let send_unsub = alice.send_rpc(
        "unsub-fair",
        "presence_unsubscribe",
        json!({"subscriptionId": sub_id}),
    );
    let (pub_res, ()) = tokio::join!(publish_all, send_unsub);
    pub_res.unwrap();

    let mut events_before_reply = 0usize;
    loop {
        let msg = alice.recv_json().await;
        if msg.get("id").and_then(|v| v.as_str()) == Some("unsub-fair") {
            assert_eq!(msg["result"], json!(true));
            break;
        }
        events_before_reply += 1;
    }

    assert!(
        events_before_reply < burst - 20,
        "client RPC was starved behind {events_before_reply}/{burst} room events"
    );
    alice.close().await;
}
