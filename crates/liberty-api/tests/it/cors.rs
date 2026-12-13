//! CORS: the per-project allowlist and the explicit dev switch.

use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use liberty_api::CorsPolicy;
use liberty_testkit::{TestResponse, TestServer, offline_builder, spawn_server};

const HOST: &str = "e2eproj1.localhost";
const STUDIO: &str = "http://localhost:3333";

async fn server(cors: CorsPolicy) -> TestServer {
    spawn_server(offline_builder().cors(cors).build().unwrap()).await
}

fn allowlist() -> CorsPolicy {
    CorsPolicy::Allowlist(BTreeMap::from([(
        "e2eproj1".parse().unwrap(),
        BTreeSet::from([STUDIO.parse::<liberty_core::Origin>().unwrap()]),
    )]))
}

async fn preflight(server: &TestServer, origin: &str) -> TestResponse {
    server
        .request(
            "OPTIONS",
            HOST,
            "/v2021-06-07/data/query/e2e",
            &[
                ("origin", origin),
                ("access-control-request-method", "POST"),
                (
                    "access-control-request-headers",
                    "authorization,content-type,x-sanity-app,last-event-id",
                ),
            ],
        )
        .await
}

fn header(response: &TestResponse, name: &str) -> Option<String> {
    response
        .headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

#[tokio::test]
async fn project_preflight_allows_listed_origin_with_credentials_and_studio_headers() {
    let response = preflight(&server(allowlist()).await, STUDIO).await;

    assert_eq!(response.status, StatusCode::NO_CONTENT);
    assert_eq!(
        header(&response, "access-control-allow-origin").as_deref(),
        Some(STUDIO)
    );
    assert_eq!(
        header(&response, "access-control-allow-credentials").as_deref(),
        Some("true")
    );
    let allowed = header(&response, "access-control-allow-headers")
        .unwrap_or_default()
        .to_ascii_lowercase();
    for studio_header in [
        "authorization",
        "content-type",
        "x-sanity-app",
        "last-event-id",
    ] {
        assert!(
            allowed.contains(studio_header),
            "{studio_header}: allow-headers was {allowed:?}"
        );
    }
}

#[tokio::test]
/// Security: a disallowed origin learns nothing it could use: no allowed
/// origin, no credentials, no mirrored methods or headers.
async fn unlisted_origin_gets_no_allow_headers() {
    let response = preflight(&server(allowlist()).await, "http://evil.test").await;
    assert_no_cors_grant(&response);

    let actual = server(allowlist())
        .await
        .request("GET", HOST, "/health", &[("origin", "http://evil.test")])
        .await;
    assert_no_cors_grant(&actual);
}

/// Security: error answers (404, 405) grant a disallowed origin nothing
/// either; the CORS layer wraps the whole router, fallbacks included.
#[tokio::test]
async fn other_origins_get_no_cors_grant_on_errors() {
    let server = server(allowlist()).await;
    let evil = [("origin", "http://evil.test")];
    for (method, path, status) in [
        ("GET", "/v2025-02-19/descriptors/x", StatusCode::NOT_FOUND),
        ("POST", "/health", StatusCode::METHOD_NOT_ALLOWED),
    ] {
        let response = server.request(method, HOST, path, &evil).await;
        assert_eq!(response.status, status, "{method} {path}");
        assert_no_cors_grant(&response);
    }
}

fn assert_no_cors_grant(response: &TestResponse) {
    for name in [
        "access-control-allow-origin",
        "access-control-allow-credentials",
        "access-control-allow-methods",
        "access-control-allow-headers",
    ] {
        assert_eq!(header(response, name), None, "{name}");
    }
}

/// Security: an origin a project allows must not open the global host,
/// where the real request could name any project in
/// `X-Sanity-Project-ID`.
#[tokio::test]
async fn global_preflight_never_allows_any_origin() {
    // `STUDIO` is allowed by project e2eproj1; the global host still
    // allows it nothing, under the allowlist and the default policy.
    for policy in [allowlist(), CorsPolicy::default()] {
        let server = server(policy).await;
        let response = server
            .request(
                "OPTIONS",
                "localhost",
                "/v2021-06-07/data/query/e2e",
                &[
                    ("origin", STUDIO),
                    ("access-control-request-method", "POST"),
                    (
                        "access-control-request-headers",
                        "authorization,x-sanity-project-id",
                    ),
                ],
            )
            .await;

        // Without `access-control-allow-origin` the browser refuses the
        // real request.
        assert_no_cors_grant(&response);
    }
}

#[tokio::test]
async fn default_policy_allows_no_origin() {
    let response = preflight(&server(CorsPolicy::default()).await, STUDIO).await;

    assert_eq!(header(&response, "access-control-allow-origin"), None);
}

#[tokio::test]
async fn dev_permissive_mirrors_any_origin() {
    let response = preflight(&server(CorsPolicy::DevPermissive).await, "http://any.test").await;

    assert_eq!(
        header(&response, "access-control-allow-origin").as_deref(),
        Some("http://any.test")
    );
}

#[tokio::test]
async fn cors_headers_are_present_on_actual_responses() {
    let response = server(allowlist())
        .await
        .request("GET", HOST, "/health", &[("origin", STUDIO)])
        .await;

    assert_eq!(
        header(&response, "access-control-allow-credentials").as_deref(),
        Some("true")
    );
}
