//! GROQ parse errors on `/data/query` (GET and POST, every API version) and
//! `/data/listen` (`channelError`), matching oracle `groq-parse-error`.

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::JSON;
use crate::data::lake::{HOST, server, store};

/// Oracle `groq-parse-error`: every recorded malformed query returns 400
/// `queryParseError` with Sanity's exact description and offsets on GET, POST,
/// and across API versions.
#[sqlx::test]
async fn query_parse_errors_match_hosted_fixture(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let eof_body = json!({"error": {
        "type": "queryParseError",
        "description": "unexpected end-of-file, expected expression",
        "query": "*[_type == ",
        "start": 12,
        "end": 12
    }});
    for version in ["v1", "v2021-03-25", "v2025-02-19", "vX"] {
        let path = format!("/{version}/data/query/d1?query=*%5B_type%20%3D%3D%20");
        let response = server.get(HOST, &path).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{version}");
        assert_eq!(response.json(), eof_body, "{version}");
    }
    let post_eof = server
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/query/d1",
            &[JSON],
            &json!({"query": "*[_type == "}).to_string(),
        )
        .await;
    assert_eq!(post_eof.status, StatusCode::BAD_REQUEST);
    assert_eq!(post_eof.json(), eof_body);

    let cases = [
        (
            "/v2025-02-19/data/query/d1?query=*%5B_typ",
            json!({"error": {
                "type": "queryParseError",
                "description": "expected ']' following expression",
                "query": "*[_typ",
                "start": 1,
                "end": 7
            }}),
        ),
        (
            "/v2025-02-19/data/query/d1?query=*%5B_type%20%3D%3D%20%22a%22%5D%7B",
            json!({"error": {
                "type": "queryParseError",
                "description": "expected '}' following object body",
                "query": "*[_type == \"a\"]{",
                "start": 15,
                "end": 16
            }}),
        ),
        (
            "/v2025-02-19/data/query/d1?query=*%5B_type%20%3D%3D%20%24missing%5D",
            json!({"error": {
                "type": "queryParseError",
                "description": "param $missing referenced, but not provided",
                "query": "*[_type == $missing]",
                "start": 11,
                "end": 18
            }}),
        ),
        (
            "/v2025-02-19/data/query/d1?query=nope(1)",
            json!({"error": {
                "type": "queryParseError",
                "description": "Undefined function \"nope\"",
                "query": "nope(1)",
                "end": 4
            }}),
        ),
    ];
    for (path, expected) in cases {
        let response = server.get(HOST, path).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(response.json(), expected, "{path}");
    }
}
