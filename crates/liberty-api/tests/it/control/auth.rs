//! Dev token, dev login, sessions and the CORS check.

use http::StatusCode;
use liberty_testkit::{TestResponse, TestServer, offline_state, spawn_server};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::session::{self, BEARER, HOST, OTHER_HOST, STUDIO, TOKEN};

pub(super) async fn server() -> TestServer {
    spawn_server(session::offline()).await
}

pub(super) fn header(response: &TestResponse, name: &str) -> Option<String> {
    response
        .headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

/// Security: `/check/cors` on the global host has no project to consult,
/// so it never reports an origin as allowed (guards task R4).
#[tokio::test]
async fn check_cors_on_the_global_host_never_allows() {
    for state in [offline_state(), session::offline()] {
        let server = spawn_server(state).await;
        let response = server
            .request("GET", "localhost", "/check/cors", &[("origin", STUDIO)])
            .await;

        let body = response.json();
        assert_ne!(
            body.pointer("/result/allowed"),
            Some(&json!(true)),
            "{body}"
        );
        assert_ne!(body.pointer("/allowed"), Some(&json!(true)), "{body}");
        // Any origin may read the verdict (no credentials).
        assert_eq!(
            header(&response, "access-control-allow-origin").as_deref(),
            Some("*")
        );
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn check_cors_answers_for_the_host_project(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = spawn_server(session::with_database(pool, connect).await).await;

    let allowed = server
        .request("GET", HOST, "/check/cors", &[("origin", STUDIO)])
        .await;
    assert_eq!(
        allowed.json(),
        json!({"result": {"allowed": true, "withCredentials": true}})
    );
    assert_eq!(
        header(&allowed, "access-control-allow-origin").as_deref(),
        Some(STUDIO)
    );

    let other = server
        .request(
            "GET",
            HOST,
            "/check/cors",
            &[("origin", "http://evil.test")],
        )
        .await;
    assert_eq!(
        other.json(),
        json!({"result": {"allowed": false, "withCredentials": false}})
    );

    let missing = server
        .request("GET", OTHER_HOST, "/check/cors", &[("origin", STUDIO)])
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(missing.json()["errorCode"], "SIO-404-PNF");
    assert_eq!(
        header(&missing, "access-control-allow-origin").as_deref(),
        Some("*")
    );
}

/// `@sanity/client` (`live.events()`) and Studio's CORS probe build the
/// URL from the client's versioned base: `/v{v}/check/cors`. It answers
/// exactly like `/check/cors`.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn check_cors_answers_on_the_versioned_path(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = spawn_server(session::with_database(pool, connect).await).await;
    for version in ["vX", "v1", "v2021-03-26"] {
        let path = format!("/{version}/check/cors?tag=sanity.studio.cors-check");
        let allowed = server
            .request("GET", HOST, &path, &[("origin", STUDIO)])
            .await;
        assert_eq!(allowed.status, StatusCode::OK, "{path}");
        assert_eq!(
            allowed.json(),
            json!({"result": {"allowed": true, "withCredentials": true}}),
            "{path}"
        );
        let global = server
            .request("GET", "localhost", &path, &[("origin", STUDIO)])
            .await;
        assert_eq!(
            global.json(),
            json!({"result": {"allowed": false, "withCredentials": false}}),
            "{path}"
        );
        let missing = server
            .request("GET", OTHER_HOST, &path, &[("origin", STUDIO)])
            .await;
        assert_eq!(missing.json()["errorCode"], "SIO-404-PNF", "{path}");
    }
    let bad_version = server
        .request("GET", HOST, "/vfoo/check/cors", &[("origin", STUDIO)])
        .await;
    assert_eq!(bad_version.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn wrong_token_is_401_session_not_found() {
    let response = server()
        .await
        .request(
            "GET",
            HOST,
            "/v2021-06-07/users/me",
            &[("authorization", "Bearer nope")],
        )
        .await;

    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    insta::assert_json_snapshot!(response.json());
}

/// Security: a token is only valid in the projects it is configured for.
#[tokio::test]
async fn token_for_another_project_is_401() {
    let response = server()
        .await
        .request("GET", OTHER_HOST, "/v2021-06-07/users/me", &[BEARER])
        .await;

    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn malformed_authorization_is_400() {
    let response = server()
        .await
        .request(
            "GET",
            HOST,
            "/v2021-06-07/users/me",
            &[("authorization", TOKEN)],
        )
        .await;

    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    insta::assert_json_snapshot!(response.json());
}

/// Security: CORS does not stop a cross-origin simple request from
/// running, so no credential may be ambient. The token in a cookie must
/// not authenticate (guards the dev login and any later session work).
#[tokio::test]
async fn auth_never_reads_cookies() {
    let server = server().await;
    for cookie in [
        TOKEN.to_owned(),
        format!("sanitySession={TOKEN}"),
        format!("token={TOKEN}"),
    ] {
        let response = server
            .request(
                "GET",
                HOST,
                "/v2021-06-07/users/me",
                &[("cookie", &cookie), ("origin", STUDIO)],
            )
            .await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{cookie}");
    }
    let id = server
        .request(
            "GET",
            HOST,
            "/v2021-06-07/auth/id",
            &[("cookie", &format!("token={TOKEN}"))],
        )
        .await;
    assert_eq!(id.status, StatusCode::UNAUTHORIZED);
}

/// Studio probes `/auth/id` with its stored token and shows `Signed out`
/// on every workspace on 401: a valid Bearer token
/// answers its user's id; no token, a wrong one or one of another project
/// is 401. Cookies are never read (`auth_never_reads_cookies`).
#[tokio::test]
async fn auth_id_answers_for_a_valid_bearer_token_else_401() {
    let server = server().await;
    let path = "/v2021-06-07/auth/id";
    let id = server.request("GET", HOST, path, &[BEARER]).await;
    assert_eq!(id.status, StatusCode::OK);
    // The hosted API answers the caller's `sanityUserId` and no `expiry`
    // (fixture `auth`).
    let body = id.json();
    assert_eq!(body, json!({"id": session::user().id()}));
    let me = server
        .request("GET", HOST, "/v2021-06-07/users/me", &[BEARER])
        .await;
    assert_eq!(body["id"], me.json()["sanityUserId"]);
    let wrong = ("authorization", "Bearer not-the-token-0123456789abcdef");
    for (host, headers) in [
        (HOST, &[][..]),
        (HOST, &[wrong][..]),
        (OTHER_HOST, &[BEARER][..]),
    ] {
        let refused = server.request("GET", host, path, headers).await;
        assert_eq!(
            refused.status,
            StatusCode::UNAUTHORIZED,
            "{host} {headers:?}"
        );
    }
    let logout = server
        .request("POST", HOST, "/v2021-06-07/auth/logout", &[BEARER])
        .await;
    assert_eq!(logout.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn providers_list_the_dev_login_only_when_enabled() {
    let enabled = server()
        .await
        .get(HOST, "/v2026-11-24/auth/providers")
        .await;
    insta::assert_json_snapshot!(enabled.json());

    let disabled = spawn_server(session::offline_builder().dev_login(None).build().unwrap())
        .await
        .get(HOST, "/v2026-11-24/auth/providers")
        .await;
    assert_eq!(disabled.json(), json!({"providers": []}));
}
