//! Export admission (audit `store/export-not-snapshot`, review C1/I2): an
//! export reads one snapshot, which pins a pooled connection from its
//! first page to its last, so exports have their own gate carved out of
//! the pool (`HttpLimits::max_concurrent_exports`), never the query slots
//! or the reserve; past it an export is a 503 before any body. A snapshot
//! that ends early (here an operator's `RequestLimits::export_max_snapshot`;
//! the rate floor is the store's test) ends the stream with the hosted
//! export error line.

use std::time::Duration;

use futures_util::future::join_all;
use http::StatusCode;
use liberty_api::{GateKind, TrustedProxies};
use liberty_core::{HttpLimits, RequestLimits};
use liberty_store::StoreOptions;
use liberty_testkit::TEST_LIMITS;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::lake::{
    ADMIN, HOST, server, server_with, server_with_gates, store, store_over, wait_for_in_use,
};
use super::query::overload::{DOCS, lock_documents};

pub(super) const EXPORT: &str = "/v2025-02-19/data/export/d1";

/// The hosted mid-stream export error.
const HOSTED_ERROR_LINE: &str =
    "{\"error\":{\"description\":\"Internal server error\",\"type\":\"internalError\"}}\n";

/// Exports stalled on their first page (here behind a lock; a slow reader
/// holds the same) never take the query slots: a GROQ query beside more
/// of them than there are query slots still answers at once, and every
/// export is served (200) or refused before its body (503).
#[sqlx::test]
async fn stalled_exports_leave_the_query_slots_free(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Eight connections: a reserve of two, six for queries and exports.
    let pool = pool
        .max_connections(8)
        .acquire_timeout(Duration::from_secs(1))
        .connect_lazy_with(connect.clone());
    let store = store_over(pool, &StoreOptions::TEST, &DOCS).await;
    let server = server(store).await;
    let lock = lock_documents(&connect).await;
    let exports = join_all((0..6).map(|_| server.request("GET", HOST, EXPORT, &[ADMIN])));
    let query = async {
        // Long enough for the exports to take what they may.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let answered = tokio::time::timeout(
            Duration::from_secs(3),
            server.request("GET", HOST, "/v2025-02-19/data/query/d1?query=1", &[ADMIN]),
        )
        .await;
        drop(lock);
        answered.expect("the exports held every query slot")
    };
    let (exports, answered) = tokio::join!(exports, query);
    assert_eq!(answered.status, StatusCode::OK, "{:?}", answered.body);
    let statuses: Vec<_> = exports.iter().map(|r| r.status).collect();
    assert!(statuses.contains(&StatusCode::OK), "{statuses:?}");
    assert!(
        statuses
            .iter()
            .all(|s| *s == StatusCode::OK || *s == StatusCode::SERVICE_UNAVAILABLE),
        "{statuses:?}"
    );
}

/// With every export slot taken, the next export is a 503 with
/// `Retry-After` at once, before any NDJSON body; the held one completes.
#[sqlx::test]
async fn an_export_over_capacity_is_503_before_any_body(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &DOCS).await;
    let (server, gates) = server_with_gates(store, |state| {
        state.limits(HttpLimits {
            max_concurrent_exports: 1,
            ..TEST_LIMITS
        })
    })
    .await;
    let lock = lock_documents(&connect).await;
    let held = server.request("GET", HOST, EXPORT, &[ADMIN]);
    let refused = async {
        wait_for_in_use(&gates, GateKind::Export, 1).await;
        let refused = tokio::time::timeout(
            Duration::from_secs(3),
            server.request("GET", HOST, EXPORT, &[ADMIN]),
        )
        .await;
        drop(lock);
        refused.expect("the second export waited instead of being refused")
    };
    let (held, refused) = tokio::join!(held, refused);
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(refused.headers.contains_key(http::header::RETRY_AFTER));
    assert_ne!(
        refused.headers.get(http::header::CONTENT_TYPE).unwrap(),
        "application/x-ndjson"
    );
    assert_eq!(held.status, StatusCode::OK, "{:?}", held.body);
    assert_eq!(
        String::from_utf8_lossy(&held.body).lines().count(),
        DOCS.len()
    );
}

/// A snapshot past its maximum lifetime ends the export: the documents
/// read so far, then exactly the hosted error line (here a zero lifetime,
/// so the stream ends after its first page).
#[sqlx::test]
async fn an_export_past_its_snapshot_lifetime_ends_with_the_hosted_error_line(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &DOCS).await;
    let server = server_with(store, |state| {
        state.request_limits(RequestLimits {
            export_page_size: std::num::NonZeroUsize::MIN,
            export_max_snapshot: Some(Duration::ZERO),
            ..RequestLimits::DEFAULT
        })
    })
    .await;
    let res = server.request("GET", HOST, EXPORT, &[ADMIN]).await;
    assert_eq!(res.status, StatusCode::OK);
    let body = String::from_utf8(res.body.to_vec()).unwrap();
    let (first, rest) = body.split_once('\n').expect("a document line");
    let doc: serde_json::Value = serde_json::from_str(first).unwrap();
    assert_eq!(doc["_id"], "a", "{body}");
    assert_eq!(rest, HOSTED_ERROR_LINE, "{body}");
}

/// One peer saturating its per-peer export share gets 503 with `Retry-After`
/// while a second peer can still take a remaining global slot; dropping the
/// first peer's export frees its slot so it can export again.
#[sqlx::test]
async fn one_peer_cannot_hold_every_export_slot(pool: PgPoolOptions, connect: PgConnectOptions) {
    // Ten connections: reserve 2, leaving 8 (a quarter = 2 export slots).
    let pool = pool.max_connections(10).connect_lazy_with(connect.clone());
    let store = store_over(pool, &StoreOptions::TEST, &DOCS).await;
    let trusted = TrustedProxies::new(["127.0.0.1".parse().unwrap(), "::1".parse().unwrap()]);
    let (server, gates) = server_with_gates(store, |state| {
        state.trusted_proxies(trusted).limits(HttpLimits {
            max_concurrent_exports: 2,
            ..TEST_LIMITS
        })
    })
    .await;
    assert_eq!(
        gates
            .snapshots()
            .iter()
            .find(|snap| snap.gate == GateKind::Export)
            .unwrap()
            .capacity,
        2
    );
    let peer_a = [ADMIN, ("x-forwarded-for", "198.51.100.1")];
    let peer_b = [ADMIN, ("x-forwarded-for", "198.51.100.2")];

    let lock = lock_documents(&connect).await;
    let a_first = server.request("GET", HOST, EXPORT, &peer_a);
    let rest = async {
        wait_for_in_use(&gates, GateKind::Export, 1).await;
        // Peer A's second concurrent export is refused at once (503) even
        // though a second global export slot is free.
        let a_second = tokio::time::timeout(
            Duration::from_secs(3),
            server.request("GET", HOST, EXPORT, &peer_a),
        )
        .await
        .expect("peer A's second export waited instead of being refused");
        assert_eq!(a_second.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(a_second.headers.contains_key(http::header::RETRY_AFTER));
        // Peer B still gets the second global export slot.
        let b_first = server.request("GET", HOST, EXPORT, &peer_b);
        let release = async {
            wait_for_in_use(&gates, GateKind::Export, 2).await;
            drop(lock);
        };
        let (b_first, ()) = tokio::join!(b_first, release);
        b_first
    };
    let (a_first, b_first) = tokio::join!(a_first, rest);
    assert_eq!(a_first.status, StatusCode::OK, "{:?}", a_first.body);
    assert_eq!(b_first.status, StatusCode::OK, "{:?}", b_first.body);

    // Dropping Peer A's finished export frees its per-peer slot.
    let a_after = server.request("GET", HOST, EXPORT, &peer_a).await;
    assert_eq!(a_after.status, StatusCode::OK, "{:?}", a_after.body);
}
