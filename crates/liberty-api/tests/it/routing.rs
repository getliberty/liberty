//! Host routing, typed extractors, error shapes and request ids.

use http::StatusCode;
use liberty_testkit::{TestServer, offline_state, spawn_server};
use liberty_wire::hosts::SANITY_API_SUFFIXES;
use serde_json::json;

const HOST: &str = "e2eproj1.localhost";

async fn server() -> TestServer {
    spawn_server(offline_state()).await
}

#[tokio::test]
async fn health_returns_ok() {
    let response = server().await.get(HOST, "/health").await;

    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json(), json!({"status": "ok"}));
}

#[tokio::test]
async fn health_is_served_on_the_global_host_too() {
    let response = server().await.get("localhost", "/health").await;

    assert_eq!(response.status, StatusCode::OK);
}

#[tokio::test]
async fn data_endpoint_returns_sanity_shaped_501() {
    let response = server()
        .await
        .get(HOST, "/v2021-06-07/data/mutate/e2e")
        .await;

    assert_eq!(response.status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        response.json(),
        json!({
            "statusCode": 501,
            "error": "Not Implemented",
            "message": "GET /v2021-06-07/data/mutate/e2e is not implemented",
        })
    );
}

#[tokio::test]
async fn unknown_route_falls_back_to_501() {
    let response = server().await.get(HOST, "/v1/unknown").await;

    assert_eq!(response.status, StatusCode::NOT_IMPLEMENTED);
}

#[tokio::test]
async fn data_endpoint_rejects_an_invalid_api_version() {
    let response = server()
        .await
        .get(HOST, "/v2021-02-31/data/query/e2e")
        .await;

    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.json()["statusCode"], json!(400));
}

#[tokio::test]
async fn data_endpoint_rejects_an_invalid_dataset() {
    let response = server().await.get(HOST, "/v1/data/query/Bad.Name").await;

    assert_eq!(response.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn data_endpoint_needs_a_project_host() {
    let response = server().await.get("localhost", "/v1/data/query/e2e").await;

    assert_eq!(response.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn unknown_host_returns_400_with_the_reason() {
    let response = server()
        .await
        .get("e2eproj1.evil.com", "/v1/data/query/e2e")
        .await;

    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        response.json(),
        json!({"statusCode": 400, "error": "Bad Request",
            "message": "unknown host: host does not end in a configured API suffix"})
    );
}

#[tokio::test]
async fn health_answers_on_any_host() {
    let server = server().await;
    for host in ["127.0.0.1:7350", "e2eproj1.evil.com"] {
        assert_eq!(server.get(host, "/health").await.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn only_the_exact_health_path_skips_host_resolution() {
    let server = server().await;
    for path in ["/", "/healthz", "/health/", "/v1/health"] {
        let status = server.get("e2eproj1.evil.com", path).await.status;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
}

#[tokio::test]
async fn sanity_hosts_are_not_served_by_default() {
    let response = server()
        .await
        .get(
            &format!("e2eproj1.{}", SANITY_API_SUFFIXES[1]),
            "/v1/data/query/e2e",
        )
        .await;

    assert_eq!(response.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn project_header_on_the_global_host_selects_the_project() {
    let server = server().await;
    let path = "/v1/data/mutate/e2e";
    let with_header = server
        .request(
            "GET",
            "localhost",
            path,
            &[("X-Sanity-Project-ID", "e2eproj1")],
        )
        .await;
    assert_eq!(with_header.status, StatusCode::NOT_IMPLEMENTED);

    let bad_header = server
        .request(
            "GET",
            "localhost",
            path,
            &[("X-Sanity-Project-ID", "bad_id")],
        )
        .await;
    assert_eq!(bad_header.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn every_response_carries_a_request_id() {
    let server = server().await;
    let generated = server.get(HOST, "/health").await;
    assert!(generated.headers.contains_key("x-request-id"));

    let echoed = server
        .request("GET", HOST, "/health", &[("x-request-id", "abc-123")])
        .await;
    assert_eq!(
        echoed
            .headers
            .get("x-request-id")
            .and_then(|v| v.to_str().ok()),
        Some("abc-123")
    );
}

/// Every M1 path (with placeholder segments) not implemented yet reaches a
/// registered row: the scope checks pass and the shared 501 answers, never
/// a 404. Implemented paths have their own tests (`data::{query, doc,
/// listen}`, `history`; `auth`, `users`, `projects`, `preferences`, `inert`).
#[tokio::test]
async fn router_registers_every_m1_route() {
    let server = server().await;
    let paths = ["/v2025-02-19/data/mutate/production"];
    for path in paths {
        let response = server.get(HOST, path).await;
        assert_eq!(response.status, StatusCode::NOT_IMPLEMENTED, "{path}");
    }
}

/// Both Sanity error bodies, one row of each new kind.
#[tokio::test]
async fn api_error_renders_both_envelopes() {
    use axum::body::to_bytes;
    use axum::response::IntoResponse;
    use liberty_api::{ApiError, BadRequestKind};

    let errors = [
        ApiError::BadRequest {
            kind: BadRequestKind::HttpInvalidRequestBody {
                body_truncated: false,
            },
            description: "Invalid JSON body".into(),
        },
        ApiError::BadRequest {
            kind: BadRequestKind::HttpInvalidQueryParams,
            description: "$a: not JSON".into(),
        },
        ApiError::UnknownQueryParameters {
            names: vec!["drafts".into()],
        },
        ApiError::DatasetNotFound(liberty_core::DatasetScope {
            project: "p".parse().unwrap(),
            dataset: "x".parse().unwrap(),
        }),
        ApiError::ProjectNotFound,
        ApiError::MalformedAuthorization,
        ApiError::from(liberty_auth::AuthError::SessionNotFound),
    ];
    let mut rendered = Vec::new();
    for error in errors {
        let response = error.into_response();
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        rendered.push(json!({"status": status, "body": body}));
    }
    insta::assert_json_snapshot!(rendered);
}

/// The asset upload and CDN routes are registered rows: their scope
/// checks pass and the shared 501 answers until M4 builds them (the CDN
/// paths are not versioned; they carry project and dataset in the path).
#[tokio::test]
async fn router_registers_asset_and_cdn_routes() {
    let server = server().await;
    let paths = [
        "/v2025-02-19/assets/images/production",
        "/v2025-02-19/assets/files/production",
        "/images/e2eproj1/production/abc-10x20.jpg",
        "/images/e2eproj1/production/abc-10x20.jpg/vanity.jpg",
        "/files/e2eproj1/production/abc.pdf",
    ];
    for path in paths {
        let response = server.get(HOST, path).await;
        assert_eq!(response.status, StatusCode::NOT_IMPLEMENTED, "{path}");
        assert_eq!(
            response.json()["message"],
            format!("GET {path} is not implemented"),
            "{path}"
        );
    }
    // A CDN path checks its dataset and project like any scoped route.
    let bad_dataset = server
        .get(HOST, "/images/e2eproj1/Bad!/abc-10x20.jpg")
        .await;
    assert_eq!(bad_dataset.status, StatusCode::BAD_REQUEST);
    let other_project = server
        .get(HOST, "/files/otherproj/production/abc.pdf")
        .await;
    assert_eq!(other_project.status, StatusCode::NOT_FOUND);
}

/// Every asset failure clients can meet, in its envelope.
#[tokio::test]
async fn error_codes_render_asset_errors() {
    use axum::body::to_bytes;
    use axum::response::IntoResponse;
    use liberty_api::{ApiError, AssetRefusal};

    let errors = [
        AssetRefusal::EmptyBody,
        AssetRefusal::UnsupportedImageType,
        AssetRefusal::PermissionDenied,
        AssetRefusal::HashCollision,
        AssetRefusal::TooLarge { limit: 1024 },
        AssetRefusal::InvalidImage,
    ];
    let mut rendered = Vec::new();
    for error in errors {
        let response = ApiError::from(error).into_response();
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        rendered.push(json!({"status": status, "body": body}));
    }
    insta::assert_json_snapshot!(rendered);
}
