//! `/data/query` results and the clients that take them slowly (SEC-1,
//! `api/slow-readers-stall-queries`): a result must be sent whole by its
//! completion deadline (`HttpLimits::min_result_rate`), so a reader slow
//! enough to hold a large result for minutes, yet fast enough for the
//! stall and rate rules, cannot keep its result memory.

use std::num::NonZeroU64;
use std::time::Duration;

use http::StatusCode;
use liberty_core::{HttpLimits, Limits};
use liberty_store::StoreOptions;
use liberty_testkit::TEST_LIMITS;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpSocket;

use super::super::lake::{HOST, query_slots, server_with, store_over};

/// Bytes the trickling reader takes at a time, and how often (~160 KiB/s:
/// far above `min_response_rate` (240 B/s), well within `response_write_stall`,
/// 25x slower than `min_result_rate` (4 MiB/s) so a 16 MiB result would take
/// ~102 s, yet fast enough to drain the kernel loopback buffer within a few
/// seconds once the server drops the connection).
const SIP: usize = 8 << 10;
const SIP_EVERY: Duration = Duration::from_millis(50);
/// The size of the 16 MiB result the slow reader requests.
const RESULT: usize = 16 << 20;

/// A reader that keeps taking a 16 MiB result at about 160 KiB/s, through
/// a small receive buffer the kernel does not grow: far above
/// `min_response_rate` (240 B/s), and an 8 KiB chunk every 50 ms, well
/// within `response_write_stall`. Before the completion deadline it held
/// the result's memory for over a minute (a query waiting for that memory
/// still timed out, 504). Its deadline is 8 s + 16 MiB at 4 MiB/s = 12 s
/// from the request: after the blocked query times out (`request_timeout =
/// 8 s`, which the large result itself must also meet on a loaded machine:
/// 3 s was not enough at load 24), and well before `response_write_stall`
/// (20 s). Waiting for the
/// trickling reader to observe EOF/reset (with fewer than `RESULT` bytes
/// received) proves the server dropped the connection and freed the result
/// memory before the next query runs, with no fixed wall-clock sleep.
#[sqlx::test]
async fn a_slow_reader_is_dropped_at_its_result_deadline(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let text = "x".repeat(1 << 20);
    let doc = format!(r#"{{"_id":"big","_type":"t","text":"{text}"}}"#);
    let pool = pool.max_connections(3).connect_lazy_with(connect);
    assert_eq!(query_slots(3), 1);
    let store = store_over(pool, &StoreOptions::TEST, &[&doc]).await;
    let mut query_limits = Limits::DEFAULT.query;
    query_limits.memory.output = 32 << 20;
    let server = server_with(store, |state| {
        state
            .limits(HttpLimits {
                request_timeout: Duration::from_secs(8),
                response_write_stall: Duration::from_secs(20),
                min_result_rate: NonZeroU64::new(4 << 20).unwrap(),
                ..TEST_LIMITS
            })
            .query_limits(query_limits)
    })
    .await;
    let copies = vec!["*%5B_id%3D%3D%27big%27%5D%5B0%5D.text"; 16].join(",");
    let path = format!("/v1/data/query/d1?query=%5B{copies}%5D");
    let addr = server.base_url.trim_start_matches("http://");
    // A small, fixed receive buffer: the kernel does not grow it to take
    // the whole result on the reader's behalf.
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(16 << 10).unwrap();
    let mut reader = socket.connect(addr.parse().unwrap()).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {HOST}\r\n\r\n");
    reader.write_all(request.as_bytes()).await.unwrap();
    let mut status = [0_u8; 12];
    reader.read_exact(&mut status).await.unwrap();
    assert_eq!(&status, b"HTTP/1.1 200");
    let trickle = tokio::spawn(async move {
        let mut sip = [0_u8; SIP];
        let mut total = 0_usize;
        loop {
            // An end or a reset: the connection is gone, nothing to take.
            match reader.read(&mut sip).await {
                Ok(0) | Err(_) => return total,
                Ok(n) => total += n,
            }
            tokio::time::sleep(SIP_EVERY).await;
        }
    });
    let small = "/v1/data/query/d1?query=1";
    let blocked = server.request("GET", HOST, small, &[]).await;
    assert_eq!(blocked.status, StatusCode::GATEWAY_TIMEOUT);
    let read = tokio::time::timeout(Duration::from_secs(30), trickle)
        .await
        .expect("the slow reader was never dropped past its result deadline")
        .unwrap();
    assert!(
        read < RESULT,
        "the slow reader received the whole result ({read} bytes) instead of being cut off"
    );
    let freed = server.request("GET", HOST, small, &[]).await;
    assert_eq!(freed.status, StatusCode::OK, "{:?}", freed.body);
}
