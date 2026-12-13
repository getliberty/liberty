//! Request text is charged to one process-wide budget before it is kept
//! (security audit 2026-12-05, `sec/prebudget-body-params-memory`): the
//! attack, scaled down, is many anonymous query bodies of `[0,0,…]` params
//! to a project that need not exist, each parsed before any query slot or
//! memory share applies. With 1,000 bytes of text for one client, a body
//! that would take the server past it is answered 503 at once, while the
//! budget's own share holds; once that request ends, the next one fits.
//!
//! The text is invalid JSON (its array never closes), so a request the
//! budget lets through is the parse's 400, before anything asks the store
//! (which an offline server does not have, and would answer 503).

use http::StatusCode;
use liberty_core::HttpLimits;
use liberty_testkit::TEST_LIMITS;
use tokio::io::AsyncWriteExt;

use super::support::{SHORT, connect, read_status, server};

/// Memory for 4,000 bytes of request text
/// (`HttpLimits::PARSED_BYTES_PER_TEXT_BYTE` per byte), 1,000 of them for
/// one client address (every request here comes from 127.0.0.1).
pub(super) const LIMITS: HttpLimits = HttpLimits {
    body_memory: HttpLimits::body_memory_for(4 * 1000),
    body_memory_per_client: HttpLimits::body_memory_for(1000),
    ..TEST_LIMITS
};

/// A query body of about `bytes` whose params are `[0,0,…` (unclosed).
pub(super) fn zeros_body(bytes: usize) -> String {
    let zeros = vec!["0"; bytes / 2].join(",");
    format!(r#"{{"query":"$a","params":{{"a":[{zeros}}}}}"#)
}

/// The head of a query POST of `length` body bytes.
fn post_head(length: usize) -> String {
    forwarded_post_head(length, "")
}

/// The head of a query POST of `length` body bytes with `extra` header
/// lines (each ending in `\r\n`).
pub(super) fn forwarded_post_head(length: usize, extra: &str) -> String {
    format!(
        "POST /v2025-02-19/data/query/d1 HTTP/1.1\r\nHost: anything.localhost\r\n\
         content-type: application/json\r\ncontent-length: {length}\r\n{extra}\r\n"
    )
}

#[tokio::test]
async fn a_body_past_the_budget_is_503_before_it_is_parsed() {
    let server = server(&LIMITS).await;
    let body = zeros_body(2000);
    let mut stream = connect(&server).await;
    stream
        .write_all(post_head(body.len()).as_bytes())
        .await
        .unwrap();
    // The server may answer before the whole body is written.
    let written = stream.write_all(body.as_bytes()).await;
    assert_eq!(
        read_status(&mut stream).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "{written:?}"
    );
}

/// One upload holds 600 bytes of the budget mid-body; a second request of
/// 600 bytes is refused, and is read and parsed once the first is gone.
#[tokio::test]
async fn the_budget_is_shared_by_every_request() {
    let server = server(&LIMITS).await;
    let body = zeros_body(600);
    let mut held = connect(&server).await;
    let head = post_head(body.len() + 100);
    held.write_all(head.as_bytes()).await.unwrap();
    held.write_all(body.as_bytes()).await.unwrap();
    tokio::time::sleep(SHORT).await;
    let mut second = connect(&server).await;
    second
        .write_all(post_head(body.len()).as_bytes())
        .await
        .unwrap();
    let written = second.write_all(body.as_bytes()).await;
    assert_eq!(
        read_status(&mut second).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "{written:?}"
    );
    drop(held);
    // The server learns of the close when the held body's read ends.
    tokio::time::sleep(SHORT).await;
    let mut third = connect(&server).await;
    third
        .write_all(post_head(body.len()).as_bytes())
        .await
        .unwrap();
    third.write_all(body.as_bytes()).await.unwrap();
    assert_eq!(read_status(&mut third).await, StatusCode::BAD_REQUEST);
}

/// The GET form carries its params in the query string: charged when the
/// request is admitted.
#[tokio::test]
async fn a_query_string_past_the_budget_is_503() {
    let server = server(&LIMITS).await;
    let zeros = vec!["0"; 1000].join(",");
    let mut stream = connect(&server).await;
    let request = format!(
        "GET /v2025-02-19/data/query/d1?query=$a&$a=[{zeros} HTTP/1.1\r\n\
         Host: anything.localhost\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    assert_eq!(
        read_status(&mut stream).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

const PASSWORD: &str = "/v1/auth/login/password";

#[tokio::test]
async fn password_submissions_charge_body_memory_before_provider_lookup() {
    let server = server(&LIMITS).await;
    for media in ["application/json", "application/x-www-form-urlencoded"] {
        let headers = [("content-type", media)];
        let response = server
            .send(
                "POST",
                "anything.localhost",
                PASSWORD,
                &headers,
                "x".repeat(1001),
            )
            .await;
        assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers["cache-control"], "no-store");
        assert_eq!(response.headers["referrer-policy"], "no-referrer");
        // An in-budget request reaches the disabled provider.
        let small = server
            .send("POST", "anything.localhost", PASSWORD, &headers, "x")
            .await;
        assert_eq!(small.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn password_endpoint_size_limit_keeps_its_plain_413() {
    use liberty_core::{Limits, RequestLimits};
    use liberty_testkit::{offline_builder, spawn_server};

    let state = offline_builder()
        .request_limits(RequestLimits {
            max_body_bytes: 32,
            ..Limits::DEFAULT.request
        })
        .build()
        .unwrap();
    let server = spawn_server(state).await;
    let response = server
        .send("POST", "anything.localhost", PASSWORD, &[], "x".repeat(33))
        .await;
    assert_eq!(response.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        response.body,
        "Failed to buffer the request body: length limit exceeded"
    );
}
