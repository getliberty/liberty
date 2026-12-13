//! The pool's reserve (security audit 2026-12-05,
//! `sec/pool-reserve-unenforced`; SEC-AB review H1): endpoints that ask
//! the store outside a query slot share the store slots, take them only
//! around their store work, and leave the query slots their connections.

use std::time::Duration;

use futures_util::future::join_all;
use http::StatusCode;
use liberty_core::Limits;
use liberty_store::StoreOptions;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use super::lake::{ADMIN, HOST, server, server_with, store_over};
use super::query::overload::{DOCS, lock_documents};

/// Security audit 2026-12-05 `sec/pool-reserve-unenforced`: a burst of
/// doc requests waiting on a lock holds at most the pool's reserve (its
/// store slots), so a query still gets a connection at once instead of a
/// 503 after the pool's acquire timeout.
#[sqlx::test]
async fn a_doc_burst_leaves_the_query_slots_their_connections(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Four connections: one query slot, one export slot and a reserve of two.
    let pool = pool
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(1))
        .connect_lazy_with(connect.clone());
    let store = store_over(pool, &StoreOptions::TEST, &DOCS).await;
    let server = server(store).await;
    let lock = lock_documents(&connect).await;
    let docs = join_all((0..6).map(|_| server.request("GET", HOST, "/v1/data/doc/d1/a", &[ADMIN])));
    let query = async {
        // Long enough for the doc requests to take what they may.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let answered = server
            .request("GET", HOST, "/v2025-02-19/data/query/d1?query=1", &[ADMIN])
            .await;
        drop(lock);
        answered
    };
    let (docs, answered) = tokio::join!(docs, query);
    assert_eq!(answered.status, StatusCode::OK, "{:?}", answered.body);
    assert!(
        docs.iter().all(|r| r.status == StatusCode::OK),
        "{:?}",
        docs.iter().map(|r| r.status).collect::<Vec<_>>()
    );
}

/// SEC-AB review H1: an anonymous client that trickles request bodies
/// (here key-value writes) holds no store slot while its body arrives, so
/// a doc fetch beside more such uploads than there are store slots is
/// still served at once.
#[sqlx::test]
async fn trickled_bodies_hold_no_store_slot(pool: PgPoolOptions, connect: PgConnectOptions) {
    // Four connections: one query slot, one export slot and two store slots.
    let pool = pool.max_connections(4).connect_lazy_with(connect);
    let store = store_over(pool, &StoreOptions::TEST, &DOCS).await;
    let server = server(store).await;
    let addr = server.base_url.trim_start_matches("http://");
    let mut uploads = Vec::new();
    for _ in 0..3 {
        let mut upload = TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "PUT /v2025-02-19/users/me/keyvalue HTTP/1.1\r\nHost: {HOST}\r\n\
             content-type: application/json\r\ncontent-length: 1000\r\n\r\n["
        );
        upload.write_all(head.as_bytes()).await.unwrap();
        uploads.push(upload);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = std::time::Instant::now();
    let doc = server
        .request("GET", HOST, "/v1/data/doc/d1/a", &[ADMIN])
        .await;
    assert_eq!(doc.status, StatusCode::OK, "{:?}", doc.body);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    drop(uploads);
}

/// Authentication already supplied this caller's complete user and role.
/// Result admission still applies when the store is occupied by other requests.
#[sqlx::test]
async fn local_user_labels_do_not_wait_for_store_slots(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = pool.max_connections(4).connect_lazy_with(connect.clone());
    let store = store_over(pool, &StoreOptions::TEST, &DOCS).await;
    let server = server(store).await;
    let mut lock = lock_documents(&connect).await;
    let docs = join_all((0..2).map(|_| server.request("GET", HOST, "/v1/data/doc/d1/a", &[ADMIN])));
    let who = async {
        while sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_locks WHERE NOT granted
             AND relation = 'public.documents'::regclass
             AND pg_backend_pid() = ANY(pg_blocking_pids(pid))",
        )
        .fetch_one(&mut lock)
        .await
        .unwrap()
            < 2
        {
            tokio::task::yield_now().await;
        }
        let reply = tokio::time::timeout(
            Duration::from_secs(2),
            server.request("GET", HOST, "/v1/users/me", &[ADMIN]),
        )
        .await;
        drop(lock);
        reply
    };
    let (docs, me) =
        tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(docs, who) })
            .await
            .unwrap();
    assert_eq!(
        me.expect("local profile must not wait on locked documents")
            .status,
        StatusCode::OK
    );
    assert!(docs.iter().all(|doc| doc.status == StatusCode::OK));
}

/// Audit `api/queued-response-memory`: one address sends more doc requests
/// than result memory holds replies at once (a share a third over one
/// reply, one query slot). The rest are staged, or wait holding nothing and
/// are written again; none holds a store slot while it waits, so all are
/// answered.
#[sqlx::test]
async fn doc_replies_past_result_memory_are_all_answered(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Four connections: one query slot (one share), two store slots.
    let pool = pool.max_connections(4).connect_lazy_with(connect);
    let store = store_over(pool, &StoreOptions::TEST, &DOCS).await;
    let doc = "/v1/data/doc/d1/a,b,c";
    let one = server(store.clone())
        .await
        .request("GET", HOST, doc, &[ADMIN])
        .await;
    assert_eq!(one.status, StatusCode::OK, "{:?}", one.body);
    let mut limits = Limits::DEFAULT.query;
    // Room for the `ms` field to grow by a few digits.
    limits.memory.output = (one.body.len() as u64 + 8) * 4 / 3;
    let server = server_with(store, |state| state.query_limits(limits)).await;
    let replies = tokio::time::timeout(
        Duration::from_secs(10),
        join_all((0..15).map(|_| server.request("GET", HOST, doc, &[ADMIN]))),
    )
    .await
    .unwrap();
    assert!(
        replies.iter().all(|reply| reply.status == StatusCode::OK),
        "{:?}",
        replies.iter().map(|reply| reply.status).collect::<Vec<_>>()
    );
}
