//! Even the empty alias inventory requires a live grant on the host project.

use http::StatusCode;
use liberty_core::AuthLimits;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, LoginFixture};
use crate::control::session::{BEARER, HOST, OTHER_HOST, PROJECT};

const PATH: &str = "/v2025-09-16/aliases";

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn aliases_require_a_current_dataset_grant_on_the_project_host(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member(PROJECT, ALICE_ID, "viewer").await;
    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let bearer = format!("Bearer {token}");
    let auth = &[("authorization", bearer.as_str())];
    let fetch = async |host: &str| fx.server.request("GET", host, PATH, auth).await;
    let reply = fetch(HOST).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.json(), json!([]));
    let foreign = fetch(OTHER_HOST).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    let absent = fetch("missing.localhost").await;
    assert_eq!(absent.status, foreign.status);
    assert_eq!(absent.json(), foreign.json());
    assert_eq!(fetch("localhost").await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        fx.server.request("POST", HOST, PATH, auth).await.status,
        StatusCode::NOT_IMPLEMENTED
    );
    // Organization administrators can see both projects, but visibility
    // alone does not grant dataset reads after direct membership ends.
    fx.store
        .access()
        .organization_memberships()
        .upsert(
            &"default".parse().unwrap(),
            &ALICE_ID.parse().unwrap(),
            "administrator",
        )
        .await
        .unwrap();
    assert_eq!(fetch(OTHER_HOST).await.status, StatusCode::NOT_FOUND);
    assert!(
        fx.store
            .access()
            .memberships()
            .remove(&PROJECT.parse().unwrap(), &ALICE_ID.parse().unwrap())
            .await
            .unwrap()
    );
    assert_eq!(fetch(HOST).await.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn aliases_require_a_persisted_bearer(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    for headers in [&[][..], &[BEARER]] {
        assert_eq!(
            fx.server.request("GET", HOST, PATH, headers).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        fx.server.get("localhost", PATH).await.status,
        StatusCode::NOT_FOUND
    );
}
