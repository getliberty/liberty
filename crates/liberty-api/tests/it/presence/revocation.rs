//! Live revocation tests for Studio Live Presence: revoking a session
//! immediately terminates its open WebSocket with close code `4001` and
//! broadcasts `disconnect` for every announced session to peer editors.

use liberty_auth::SessionToken;
use liberty_core::PresenceLimits;
use liberty_wire::presence::close_code;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{PresenceEnv, SOCKET_D1, WsClient};

#[sqlx::test(migrations = false)]
async fn revoking_session_immediately_closes_socket_and_broadcasts_disconnect(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = PresenceEnv::new(pool, &connect, PresenceLimits::DEFAULT).await;
    let alice_tok = env.session("u-alice", "editor").await;
    let bob_tok = env.session("u-bob", "editor").await;

    let mut alice = WsClient::connect(&env.server, SOCKET_D1, None).await;
    alice
        .send_rpc(
            "a-auth",
            "authorization",
            json!({"authorization": format!("Bearer {alice_tok}")}),
        )
        .await;
    assert_eq!(alice.recv_json().await["result"], json!(true));

    let mut bob = WsClient::connect(&env.server, SOCKET_D1, Some(&bob_tok)).await;
    bob.send_rpc("b-sub", "presence_subscribe", json!({})).await;
    assert!(bob.recv_json().await["result"].is_string());

    alice
        .send_rpc(
            "a-ann",
            "presence_announce",
            json!({"data": {"locations": [], "sessionId": "sess-revoked"}}),
        )
        .await;
    assert!(alice.recv_json().await.get("error").is_none());
    assert_eq!(bob.recv_json().await["params"]["result"]["type"], "state");

    // Revoke Alice's session in Postgres and revalidate access generations.
    let digest = SessionToken::new(&alice_tok).sha256();
    let revoked = env
        .store
        .access()
        .sessions()
        .revoke_by_digest(&digest)
        .await
        .unwrap();
    assert!(revoked);
    env.generations.revalidate().await.unwrap();

    // Alice's WebSocket is immediately closed with 4001 UNAUTHORIZED…
    assert_eq!(
        alice.recv_close_code().await,
        Some(close_code::UNAUTHORIZED)
    );

    // …and Bob receives `disconnect` for Alice's announced session!
    let disc = bob.recv_json().await;
    assert_eq!(
        disc["params"]["result"],
        json!({
            "type": "disconnect",
            "i": "u-alice",
            "m": {"session": "sess-revoked"}
        })
    );

    bob.close().await;
}
