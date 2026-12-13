//! Session identity, logout and the revocation window.

mod memberships;
mod non_members;

use std::time::Duration;

use http::StatusCode;
use liberty_auth::SessionToken;
use liberty_core::AuthLimits;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::session::{HOST, OTHER_HOST};
use super::harness::{ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, LoginFixture};

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn auth_id_answers_a_valid_bearer_session_else_401(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "editor").await;
    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let auth_header = format!("Bearer {token}");

    let ok = fx
        .server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/auth/id",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);
    let body = ok.json();
    assert_eq!(body, json!({"id": ALICE_ID}), "the sanityUserId, no expiry");

    // No membership on p2: the session still names its user there (owner
    // decisions F6), as `/users/me` does.
    let other_project = fx
        .server
        .request(
            "GET",
            OTHER_HOST,
            "/v2025-02-19/auth/id",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(other_project.status, StatusCode::OK);
    assert_eq!(other_project.json(), json!({"id": ALICE_ID}));

    // Cookie-only request MUST stay 401 (no cookie sessions: Q6 / SEC-5).
    for cookie in [
        format!("sanitySession={token}"),
        format!("token={token}"),
        token.clone(),
    ] {
        let cookie_only = fx
            .server
            .request("GET", HOST, "/v2025-02-19/auth/id", &[("cookie", &cookie)])
            .await;
        assert_eq!(cookie_only.status, StatusCode::UNAUTHORIZED, "{cookie}");
    }

    // Anonymous stays 401.
    let anon = fx.server.get(HOST, "/v2025-02-19/auth/id").await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn logout_revokes_session(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "administrator").await;
    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let auth_header = format!("Bearer {token}");

    let before = fx
        .server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/users/me",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(before.status, StatusCode::OK);

    let logout = fx
        .server
        .request(
            "POST",
            HOST,
            "/v2025-02-19/auth/logout",
            &[("authorization", &auth_header)],
        )
        .await;
    assert!(logout.status.is_success(), "{:?}", logout.status);

    // Immediately rejected (revoked in DB + evicted from cache).
    let after = fx
        .server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/users/me",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED);

    let after_id = fx
        .server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/auth/id",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(after_id.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn revoked_session_stops_within_ttl(pool: PgPoolOptions, connect: PgConnectOptions) {
    let limits = AuthLimits::DEFAULT;
    let fx = LoginFixture::start(pool, connect, limits).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "editor").await;
    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let auth_header = format!("Bearer {token}");

    // Warm the node's SessionAuthenticator cache.
    let warm = fx
        .server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/users/me",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(warm.status, StatusCode::OK);

    // Revoke directly in Postgres (simulating another node revoking the session).
    let digest = SessionToken::new(&token).sha256();
    let revoked = fx
        .store
        .access()
        .sessions()
        .revoke_by_digest(&digest)
        .await
        .unwrap();
    assert!(revoked);

    // Advance clock past `token_cache_ttl`: the session must now be refused.
    *fx.clock.lock().unwrap() += limits.token_cache_ttl + Duration::from_millis(1);
    let expired_cache = fx
        .server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/users/me",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(expired_cache.status, StatusCode::UNAUTHORIZED);
}
