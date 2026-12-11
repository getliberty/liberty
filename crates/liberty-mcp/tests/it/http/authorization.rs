//! The `Authorization` header over HTTP: the same strict parser as the
//! API (`liberty_auth::Credentials::from_headers`), answered with 401. A
//! second header or a token that is not visible ASCII never reaches the
//! gateway, so a proxy in front and this service cannot act on different
//! credentials.

use http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use http::{HeaderValue, StatusCode};
use serde_json::json;

use super::support::{OLD, body_of, post, post_as, send};
use crate::support::FakeGateway;

async fn assert_refused(request: http::request::Builder) {
    let gateway = FakeGateway::ok();
    let call = json!({"name": "cors_list", "arguments": {}});
    let response = send(&gateway, request, "tools/call", call).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.headers()[WWW_AUTHENTICATE],
        r#"Bearer realm="liberty""#
    );
    assert!(
        body_of(response).await.is_empty(),
        "a 401 says nothing about why"
    );
    assert!(gateway.seen().is_empty(), "nothing ran");
}

#[tokio::test]
async fn mcp_refuses_duplicate_authorization_header() {
    for second in ["Bearer good", "Bearer other", "Bearer bad"] {
        assert_refused(post_as(OLD, "good").header(AUTHORIZATION, second)).await;
    }
}

#[tokio::test]
async fn mcp_refuses_non_visible_bytes_in_authorization() {
    for value in [
        &b"Bearer good\xff"[..],
        b"Bearer go\x80od",
        b"Bearer go\tod",
    ] {
        let value = HeaderValue::from_bytes(value).expect("a header value");
        assert_refused(post().header(AUTHORIZATION, value)).await;
    }
}

#[tokio::test]
async fn mcp_refuses_every_other_malformed_authorization() {
    for value in [
        "Bearer",
        "Bearer ",
        "Basic good",
        "good",
        "Bearer good extra",
    ] {
        assert_refused(post().header(AUTHORIZATION, value)).await;
    }
}

/// RFC 6750 §2.3: the query method is unsupported (MCP forbids it). Alone
/// it is no credential; next to the header it is two methods at once.
#[tokio::test]
async fn mcp_never_takes_a_token_from_the_query() {
    for query in [
        "access_token=good",
        "x=1&access_token=good&y=2",
        "access_token",
    ] {
        let uri = format!("http://localhost/mcp?{query}");
        assert_refused(post().uri(&uri)).await;
        let gateway = FakeGateway::ok();
        let both = post_as(OLD, "good").uri(&uri);
        let response = send(&gateway, both, "tools/list", json!({})).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(
            response.headers()[WWW_AUTHENTICATE],
            r#"Bearer realm="liberty", error="invalid_request""#
        );
        assert!(gateway.seen().is_empty(), "nothing ran");
    }
    for query in ["x=1", "my_access_token=good", "access_token_hint=x"] {
        let gateway = FakeGateway::ok();
        let uri = format!("http://localhost/mcp?{query}");
        let response = send(
            &gateway,
            post_as(OLD, "good").uri(&uri),
            "tools/list",
            json!({}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "{query}");
    }
}
