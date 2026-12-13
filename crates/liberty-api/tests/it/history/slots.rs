//! A transactions stream and the pool's reserve (review W13 F8): a client
//! that does not read its stream holds no store slot, so the store work
//! of other requests (here `/data/doc`) is served at once.

use std::time::{Duration, Instant};

use http::StatusCode;
use liberty_core::HttpLimits;
use liberty_store::StoreOptions;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::support::write_log;
use crate::data::lake::{ADMIN, HOST, server, server_with, store_over};

#[sqlx::test]
async fn a_slow_reader_does_not_block_a_doc_read(pool: PgPoolOptions, connect: PgConnectOptions) {
    // Four connections: two query slots and two store slots.
    let pool = pool.max_connections(4).connect_lazy_with(connect.clone());
    let server = server(store_over(pool, &StoreOptions::TEST, &[]).await).await;
    // About 4 MB of stream (each line carries a 100 kB document twice):
    // more than the socket buffers hold, so an unread stream stalls.
    let big = "x".repeat(100_000);
    let txns: Vec<(String, String)> = (0..20)
        .map(|i| {
            let doc = format!(r#"[{{"create":{{"_id":"d{i}","_type":"t","s":"{big}"}}}}]"#);
            (format!("tx{i}"), doc)
        })
        .collect();
    let refs: Vec<(&str, &str)> = txns.iter().map(|(t, m)| (t.as_str(), m.as_str())).collect();
    write_log(&server, &connect, &refs).await;
    let addr = server.base_url.trim_start_matches("http://");
    let mut readers = Vec::new();
    for _ in 0..3 {
        let mut reader = TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "GET /v2025-02-19/data/history/d1/transactions?excludeContent=true HTTP/1.1\r\n\
             Host: {HOST}\r\nauthorization: {}\r\n\r\n",
            ADMIN.1
        );
        reader.write_all(head.as_bytes()).await.unwrap();
        readers.push(reader);
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = Instant::now();
    let doc = server
        .request("GET", HOST, "/v1/data/doc/d1/d0", &[ADMIN])
        .await;
    assert_eq!(doc.status, StatusCode::OK, "{:?}", doc.body);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    drop(readers);
}

#[sqlx::test]
async fn history_ndjson_stream_releases_body_memory_while_streaming(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store_over(
        pool.max_connections(4).connect_lazy_with(connect.clone()),
        &StoreOptions::TEST,
        &[],
    )
    .await;
    let seed_server = server(store.clone()).await;
    let big = "x".repeat(100_000);
    let txns: Vec<(String, String)> = (0..10)
        .map(|i| {
            let doc = format!(r#"[{{"create":{{"_id":"d{i}","_type":"t","s":"{big}"}}}}]"#);
            (format!("tx{i}"), doc)
        })
        .collect();
    let refs: Vec<(&str, &str)> = txns.iter().map(|(t, m)| (t.as_str(), m.as_str())).collect();
    write_log(&seed_server, &connect, &refs).await;
    drop(seed_server);

    let limits = HttpLimits {
        body_memory: HttpLimits::body_memory_for(1_000),
        body_memory_per_client: HttpLimits::body_memory_for(1_000),
        ..HttpLimits::DEFAULT
    };
    let server = server_with(store, |b| b.limits(limits)).await;

    let addr = server.base_url.trim_start_matches("http://");
    let mut reader = TcpStream::connect(addr).await.unwrap();
    let big_tag = "q".repeat(800);
    let head = format!(
        "GET /v2025-02-19/data/history/d1/transactions?excludeContent=true&tag={big_tag} HTTP/1.1\r\n\
         Host: {HOST}\r\nauthorization: {}\r\n\r\n",
        ADMIN.1
    );
    reader.write_all(head.as_bytes()).await.unwrap();
    let mut status_buf = [0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(5), reader.read(&mut status_buf))
        .await
        .unwrap()
        .unwrap();
    let prefix = std::str::from_utf8(&status_buf[..n]).unwrap();
    assert!(prefix.starts_with("HTTP/1.1 200"), "{prefix}");

    // Stream is still open and unread; BodyMemory must already be released.
    let doc = server
        .request(
            "GET",
            HOST,
            &format!("/v1/data/doc/d1/d0?tag={big_tag}"),
            &[ADMIN],
        )
        .await;
    assert_eq!(doc.status, StatusCode::OK, "{:?}", doc.body);
    drop(reader);
}
