//! When a token cannot be checked (too many lookups at once, or the
//! credential store cannot be read), the HTTP service says so: 503 or 500,
//! never a 401 that would tell the client its token is bad.

use http::StatusCode;
use http::header::WWW_AUTHENTICATE;
use serde_json::json;

use super::support::{OLD, body_of, post_as, send};
use crate::support::FakeGateway;

async fn status_for(token: &str) -> StatusCode {
    let gateway = FakeGateway::ok();
    let call = json!({"name": "cors_list", "arguments": {}});
    let response = send(&gateway, post_as(OLD, token), "tools/call", call).await;
    let status = response.status();
    assert!(
        !response.headers().contains_key(WWW_AUTHENTICATE),
        "{token}"
    );
    assert!(body_of(response).await.is_empty(), "no detail for {token}");
    assert!(gateway.seen().is_empty(), "nothing ran for {token}");
    status
}

#[tokio::test]
async fn busy_credential_lookups_answer_503_not_401() {
    assert_eq!(status_for("busy").await, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn an_unreadable_credential_store_answers_500_not_401() {
    assert_eq!(
        status_for("broken").await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
}
