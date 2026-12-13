//! Response compression: the `/data` JSON answers over 1 KiB are gzipped
//! when the client accepts it, never otherwise; small answers and listener
//! streams never (the route choice itself: `routes::registry` tests).

use std::time::Duration;

use http::StatusCode;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::lake::{ADMIN, HOST, server, store};

/// A Studio-like list: 200 documents with system fields, a slug, a
/// reference and a short Portable Text body.
fn articles() -> Vec<String> {
    (0..200)
        .map(|n| {
            serde_json::json!({
                "_id": format!("article-{n:04}"),
                "_type": "article",
                "_rev": format!("rev{n:08x}"),
                "_createdAt": "2026-11-30T09:15:00Z",
                "_updatedAt": format!("2026-12-0{}T10:{:02}:00Z", 1 + n % 3, n % 60),
                "title": format!("Article number {n} about the content lake"),
                "slug": {"_type": "slug", "current": format!("article-number-{n}")},
                "author": {"_type": "reference", "_ref": format!("author-{}", n % 7)},
                "body": [{
                    "_key": format!("k{n}"),
                    "_type": "block",
                    "style": "normal",
                    "markDefs": [],
                    "children": [{"_key": format!("s{n}"), "_type": "span", "marks": [], "text": format!("Paragraph {n} of the article.")}],
                }],
            })
            .to_string()
        })
        .collect()
}

const LIST: &str = "/v2025-02-19/data/query/d1?query=*%5B_type%3D%3D%22article%22%5D";

#[sqlx::test]
async fn json_answers_are_gzipped_when_accepted(pool: PgPoolOptions, connect: PgConnectOptions) {
    let docs = articles();
    let docs: Vec<&str> = docs.iter().map(String::as_str).collect();
    let server = server(store(pool, &connect, &docs).await).await;
    let plain = server.request("GET", HOST, LIST, &[ADMIN]).await;
    let gzip = server
        .request("GET", HOST, LIST, &[ADMIN, ("accept-encoding", "gzip")])
        .await;
    assert_eq!(
        (plain.status, gzip.status),
        (StatusCode::OK, StatusCode::OK)
    );
    assert_eq!(plain.headers.get("content-encoding"), None);
    assert_eq!(gzip.headers["content-encoding"], "gzip");
    assert_eq!(gzip.body[..2], [0x1f, 0x8b], "gzip magic");
    // Run with `--no-capture` to see the measurements.
    eprintln!(
        "list of 200 documents: {} bytes plain, {} bytes gzip",
        plain.body.len(),
        gzip.body.len()
    );
    assert!(
        gzip.body.len() * 4 < plain.body.len(),
        "{} vs {}",
        gzip.body.len(),
        plain.body.len()
    );
}

#[sqlx::test]
async fn small_answers_are_never_compressed(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let small = server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/data/query/d1?query=1",
            &[ADMIN, ("accept-encoding", "gzip")],
        )
        .await;
    assert_eq!(small.status, StatusCode::OK);
    assert_eq!(small.headers.get("content-encoding"), None);
    assert_eq!(small.json()["result"], 1);
}

#[sqlx::test]
async fn listener_streams_are_never_compressed(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let mut stream = server
        .open_stream(
            HOST,
            "/v2025-02-19/data/listen/d1?query=*",
            &[ADMIN, ("accept-encoding", "gzip")],
        )
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    assert_eq!(stream.headers.get("content-encoding"), None);
    let welcome = stream.next_event(Duration::from_secs(5)).await;
    assert!(welcome.is_some_and(|event| event.contains("welcome")));
}
