//! The inert table (task R4): one case per row, every answer snapshotted.

use http::StatusCode;
use liberty_testkit::spawn_server;

use super::session::{self, BEARER, HOST};

/// One concrete request per row of `routes/inert/table.rs`, in table order.
const CASES: &[(&str, &str)] = &[
    ("GET", "/v2025-02-19/intake/telemetry-status"),
    ("POST", "/v2025-02-19/intake/batch"),
    ("POST", "/v2025-02-19/intake/tracing"),
    ("POST", "/v2025-02-19/intake/feedback"),
    ("GET", "/v2025-02-19/journey/announcements"),
    ("GET", "/v2025-02-19/journey/trial"),
    ("GET", "/v2025-02-19/journey/content-releases"),
    ("GET", "/v2025-02-19/journey/scheduled-drafts"),
    ("GET", "/v2025-02-19/journey/tasks"),
    ("GET", "/v2025-02-19/journey/comments"),
    ("GET", "/v2025-02-19/help"),
    ("GET", "/vX/projects/p1/applications?type=studio&limit=none"),
    ("GET", "/v2025-02-19/projects/p1/user-applications"),
    (
        "GET",
        "/v2025-02-19/projects/p1/user-applications/app1/config/live-manifest",
    ),
    (
        "GET",
        "/v2025-02-19/projects/p1/new-content-release-allowed",
    ),
    ("GET", "/v2025-02-19/subscriptions/project/p1"),
    ("GET", "/v2025-02-19/geoip/country"),
    ("GET", "/v2025-02-19/schedules/p1/d1"),
    (
        "GET",
        "/v2025-02-19/projects/p1/datasets/d1/settings/indexing",
    ),
    (
        "GET",
        "/v2025-02-19/projects/p1/datasets/d1/embeddings-index/settings",
    ),
    ("GET", "/v2025-02-19/descriptors/abc"),
    ("GET", "/v2025-02-19/media-libraries/ml1/assets"),
    ("GET", "/v2025-02-19/canvases/c1/query"),
    ("POST", "/v2025-02-19/dashboards/d1/mutate"),
    ("GET", "/v2025-02-19/knowledge-bases/k1/doc/a"),
    ("GET", "/v2025-02-19/agent/bundles"),
    ("GET", "/v2025-02-19/assist/tasks"),
];

#[tokio::test]
async fn inert_routes_match_table() {
    let server = spawn_server(session::offline()).await;
    let mut answers = Vec::new();
    for (method, path) in CASES {
        let response = server.request(method, HOST, path, &[BEARER]).await;
        let body = if response.body.is_empty() {
            serde_json::Value::Null
        } else {
            response.json()
        };
        answers.push(serde_json::json!({
            "request": format!("{method} {path}"),
            "status": response.status.as_u16(),
            "body": body,
        }));
        assert_ne!(
            response.status,
            StatusCode::NOT_IMPLEMENTED,
            "{method} {path}"
        );
    }
    insta::assert_json_snapshot!(answers);
}

#[tokio::test]
async fn inert_routes_check_the_api_version() {
    let server = spawn_server(session::offline()).await;
    let response = server.get(HOST, "/vnope/journey/announcements").await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
}

/// A resource type hosted nowhere here answers its named 404 to every
/// method: a write or an upload finds it missing as a read does.
#[tokio::test]
async fn unhosted_resources_are_missing_for_every_method() {
    let server = spawn_server(session::offline()).await;
    for (method, path, message) in [
        (
            "POST",
            "/v1/media-libraries/ml1/upload",
            "Media Library not found",
        ),
        (
            "POST",
            "/v1/media-libraries/ml1/mutate",
            "Media Library not found",
        ),
        (
            "GET",
            "/v1/media-libraries/ml1/listen",
            "Media Library not found",
        ),
        ("POST", "/v1/canvases/c1/mutate", "Canvas not found"),
        ("DELETE", "/vX/dashboards/d1/doc/a", "Dashboard not found"),
        (
            "GET",
            "/v1/knowledge-bases/k1/query",
            "Knowledge base not found",
        ),
    ] {
        let response = server.request(method, HOST, path, &[BEARER]).await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{method} {path}");
        assert_eq!(
            response.json(),
            serde_json::json!({"statusCode": 404, "error": "Not Found", "message": message}),
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn inert_routes_answer_their_method_only() {
    let server = spawn_server(session::offline()).await;
    for (method, path) in [
        ("DELETE", "/v2025-02-19/help"),
        ("GET", "/v2025-02-19/intake/batch"),
        ("PUT", "/v2025-02-19/projects/p1/user-applications"),
        ("POST", "/vX/projects/p1/applications"),
        ("POST", "/v2025-02-19/journey/comments"),
    ] {
        let response = server.request(method, HOST, path, &[BEARER]).await;
        assert_eq!(
            response.status,
            StatusCode::NOT_IMPLEMENTED,
            "{method} {path}"
        );
    }
}
