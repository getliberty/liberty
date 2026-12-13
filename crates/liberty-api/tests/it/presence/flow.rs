//! Happy-path Bifur presence protocol flows: token-mode & header-mode auth,
//! subscribe, rollCall, state announce, unsubscribe, explicit disconnect,
//! automatic close disconnect, and token renewal.

use liberty_core::PresenceLimits;
use liberty_wire::presence::rpc_code;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{PresenceEnv, SOCKET_D1, WsClient};

#[sqlx::test(migrations = false)]
async fn two_editors_exchange_rollcall_state_and_disconnect(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = PresenceEnv::new(pool, &connect, PresenceLimits::DEFAULT).await;
    let alice_tok = env.session("u-alice", "editor").await;
    let bob_tok = env.session("u-bob", "editor").await;

    // Editor A connects like browser Studio (no HTTP auth header → `authorization` RPC).
    let mut alice = WsClient::connect(&env.server, SOCKET_D1, None).await;
    alice
        .send_rpc(
            "a-auth",
            "authorization",
            json!({"authorization": format!("Bearer {alice_tok}")}),
        )
        .await;
    assert_eq!(
        alice.recv_json().await,
        json!({"jsonrpc": "2.0", "id": "a-auth", "result": true})
    );

    // Editor B authenticates directly on the HTTP upgrade header.
    let mut bob = WsClient::connect(&env.server, SOCKET_D1, Some(&bob_tok)).await;

    alice
        .send_rpc("a-sub", "presence_subscribe", json!({}))
        .await;
    let a_sub_id = alice.recv_json().await["result"]
        .as_str()
        .unwrap()
        .to_owned();
    bob.send_rpc("b-sub", "presence_subscribe", json!({})).await;
    let b_sub_id = bob.recv_json().await["result"].as_str().unwrap().to_owned();
    assert_ne!(a_sub_id, b_sub_id);

    // Bob sends rollCall; Alice receives rollCall with server-stamped `i = "u-bob"`.
    bob.send_rpc("b-rc", "presence_rollcall", json!({"session": "sess-bob"}))
        .await;
    let mut bob_got_reply = false;
    let mut bob_got_self_rc = false;
    for _ in 0..2 {
        let msg = bob.recv_json().await;
        if msg.get("id") == Some(&json!("b-rc")) {
            assert_eq!(msg["result"], Value::Null);
            bob_got_reply = true;
        } else {
            assert_eq!(msg["method"], "presence_subscription");
            assert_eq!(msg["params"]["subscription"], b_sub_id);
            bob_got_self_rc = true;
        }
    }
    assert!(bob_got_reply && bob_got_self_rc);

    let alice_rc = alice.recv_json().await;
    assert_eq!(
        alice_rc,
        json!({
            "jsonrpc": "2.0",
            "method": "presence_subscription",
            "params": {
                "subscription": a_sub_id,
                "result": {
                    "type": "rollCall",
                    "i": "u-bob",
                    "session": "sess-bob"
                }
            }
        })
    );

    // Alice announces locations; Bob receives `state` with `i = "u-alice"` and `m.sessionId`.
    let locations = json!([{
        "type": "document",
        "documentId": "drafts.doc-1",
        "path": ["title"],
        "lastActiveAt": "2026-12-19T00:00:00.000Z"
    }]);
    alice
        .send_rpc(
            "a-ann",
            "presence_announce",
            json!({"data": {"locations": locations, "sessionId": "sess-alice"}}),
        )
        .await;
    alice.recv_json().await;
    alice.recv_json().await;

    let bob_state = bob.recv_json().await;
    assert_eq!(
        bob_state,
        json!({
            "jsonrpc": "2.0",
            "method": "presence_subscription",
            "params": {
                "subscription": b_sub_id,
                "result": {
                    "type": "state",
                    "i": "u-alice",
                    "m": {
                        "sessionId": "sess-alice",
                        "locations": locations
                    }
                }
            }
        })
    );

    // Unsubscribe works; unknown subscription returns SUBSCRIPTION_NOT_FOUND (-32602).
    alice
        .send_rpc(
            "a-unsub",
            "presence_unsubscribe",
            json!({"subscriptionId": a_sub_id}),
        )
        .await;
    assert_eq!(
        alice.recv_json().await,
        json!({"jsonrpc": "2.0", "id": "a-unsub", "result": true})
    );
    alice
        .send_rpc(
            "a-unsub-2",
            "presence_unsubscribe",
            json!({"subscriptionId": "unknown-sub"}),
        )
        .await;
    let unsub_err = alice.recv_json().await;
    assert_eq!(unsub_err["error"]["code"], rpc_code::SUBSCRIPTION_NOT_FOUND);

    // Alice closes her socket → Bob receives automatic `disconnect` with `m.session`.
    alice.close().await;
    let bob_disc = bob.recv_json().await;
    assert_eq!(
        bob_disc,
        json!({
            "jsonrpc": "2.0",
            "method": "presence_subscription",
            "params": {
                "subscription": b_sub_id,
                "result": {
                    "type": "disconnect",
                    "i": "u-alice",
                    "m": {"session": "sess-alice"}
                }
            }
        })
    );

    bob.close().await;
}

#[sqlx::test(migrations = false)]
async fn explicit_disconnect_and_token_renewal_work_on_open_socket(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = PresenceEnv::new(pool, &connect, PresenceLimits::DEFAULT).await;
    let alice_tok = env.session("u-alice", "editor").await;
    let bob_tok = env.session("u-bob", "editor").await;

    let mut alice = WsClient::connect(&env.server, SOCKET_D1, Some(&alice_tok)).await;
    let mut bob = WsClient::connect(&env.server, SOCKET_D1, Some(&bob_tok)).await;
    bob.send_rpc("b-sub", "presence_subscribe", json!({})).await;
    assert!(bob.recv_json().await["result"].is_string());

    alice
        .send_rpc(
            "a-ann",
            "presence_announce",
            json!({"data": {"locations": [], "sessionId": "s-1"}}),
        )
        .await;
    assert_eq!(alice.recv_json().await["result"], Value::Null);
    assert_eq!(bob.recv_json().await["params"]["result"]["type"], "state");

    // Explicit `presence_disconnect` broadcasts disconnect immediately.
    alice
        .send_rpc("a-disc", "presence_disconnect", json!({"session": "s-1"}))
        .await;
    assert_eq!(alice.recv_json().await["result"], Value::Null);
    let disc = bob.recv_json().await;
    assert_eq!(disc["params"]["result"]["type"], "disconnect");
    assert_eq!(disc["params"]["result"]["m"]["session"], "s-1");

    // Token renewal via `authorization` RPC succeeds on an open socket.
    alice
        .send_rpc(
            "a-renew",
            "authorization",
            json!({"authorization": format!("Bearer {alice_tok}")}),
        )
        .await;
    assert_eq!(alice.recv_json().await["result"], json!(true));

    alice.close().await;
    bob.close().await;
}
