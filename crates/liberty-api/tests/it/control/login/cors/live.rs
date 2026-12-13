//! The CORS layer follows the stored origins: a listed origin gets the
//! grant it was stored with, an unlisted one nothing, and an add or delete
//! applies without a restart on this node and on another node sharing the
//! database, within the cache's revalidation bound.

use std::time::Duration;

use http::StatusCode;
use liberty_core::AuthLimits;
use liberty_testkit::{TestResponse, TestServer, builder_with_store, spawn_server};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{ORIGINS, add, caller, created_id};
use crate::control::auth::header;
use crate::control::login::harness::LoginFixture;
use crate::control::session::{HOST, STUDIO};

const SITE: &str = "https://site.example";
const APP: &str = "https://app.example";

/// The grant a preflight from `origin` to `p1`'s query endpoint gets:
/// `(allow-origin, allow-credentials)`.
async fn grant(server: &TestServer, origin: &str) -> (Option<String>, Option<String>) {
    let response: TestResponse = server
        .request(
            "OPTIONS",
            HOST,
            "/v2021-06-07/data/query/e2e",
            &[
                ("origin", origin),
                ("access-control-request-method", "POST"),
                ("access-control-request-headers", "authorization"),
            ],
        )
        .await;
    assert_eq!(response.status, StatusCode::NO_CONTENT);
    (
        header(&response, "access-control-allow-origin"),
        header(&response, "access-control-allow-credentials"),
    )
}

/// Polls until `origin`'s grant on `server` is `expected`; the cache
/// revalidates every second, so three seconds is a generous bound.
async fn eventually(server: &TestServer, origin: &str, expected: (Option<&str>, Option<&str>)) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let (allow, credentials) = grant(server, origin).await;
        if (allow.as_deref(), credentials.as_deref()) == expected {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{origin}: still {allow:?}/{credentials:?}, wanted {expected:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn stored_origins_apply_without_a_restart_on_every_node(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let other = spawn_server(builder_with_store(fx.store.clone()).build().unwrap()).await;
    let bearer = caller(&fx, "administrator").await;
    for node in [&fx.server, &other] {
        // Both nodes have cached `p1` without the origins.
        assert_eq!(grant(node, SITE).await, (None, None));
    }
    let site = created_id(&add(&fx, &bearer, SITE, false).await);
    created_id(&add(&fx, &bearer, APP, true).await);
    for node in [&fx.server, &other] {
        eventually(node, SITE, (Some(SITE), None)).await;
        eventually(node, APP, (Some(APP), Some("true"))).await;
        assert_eq!(grant(node, "https://evil.example").await, (None, None));
    }
    // The operator's list still applies, on the node configured with it.
    assert_eq!(grant(&fx.server, STUDIO).await.0.as_deref(), Some(STUDIO));
    assert_eq!(grant(&other, STUDIO).await, (None, None));

    let path = format!("{ORIGINS}/{site}");
    let auth = [("authorization", bearer.as_str())];
    let deleted = fx.server.request("DELETE", "localhost", &path, &auth).await;
    assert_eq!(deleted.status, StatusCode::OK);
    for node in [&fx.server, &other] {
        eventually(node, SITE, (None, None)).await;
        eventually(node, APP, (Some(APP), Some("true"))).await;
    }
}

/// Studio's first-run CORS screen polls `/check/cors` and proceeds only
/// once the origin is allowed with credentials (`corsCheck.ts`).
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn check_cors_reports_the_stored_grant(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let bearer = caller(&fx, "administrator").await;
    created_id(&add(&fx, &bearer, SITE, false).await);
    created_id(&add(&fx, &bearer, APP, true).await);
    for (origin, expected) in [
        (SITE, json!({"allowed": true, "withCredentials": false})),
        (APP, json!({"allowed": true, "withCredentials": true})),
        (
            "https://evil.example",
            json!({"allowed": false, "withCredentials": false}),
        ),
    ] {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let reply = fx
                .server
                .request("GET", HOST, "/check/cors", &[("origin", origin)])
                .await;
            if reply.json()["result"] == expected {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{origin}: {:?}",
                reply.body
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}
