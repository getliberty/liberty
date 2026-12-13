//! A slow HTTP/2 export occupies its only slot across a series of edits.
//! The last exported document must retain the pre-edit revision, while
//! every HTTP write reaches the SSE listener in order. Report the timings
//! against an equal number of edits bracketing the export. No timing gate.

use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use h2::RecvStream;
use http::StatusCode;
use liberty_api::{AdmissionGates, GateKind};
use liberty_core::RequestLimits;
use liberty_testkit::{TestServer, TestStream};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{ADMIN, HOST, WAIT, commit, next};
use crate::connection::stall::{get, http2};
use crate::data::export_slots::EXPORT;
use crate::data::lake::{server_with_gates, store, wait_for_in_use};

const WARMUP: usize = 4;
const WINDOW: u32 = 16 << 10;
const ROW_BYTES: usize = 4096;
const PACE: Duration = Duration::from_millis(20);

/// Only extend the run, never shrink the correctness case. Six rows per
/// edit leave half a window per edit to drain after the timed series.
struct Workload {
    samples: usize,
    rows: usize,
    payload: String,
}

impl Workload {
    fn new() -> Self {
        const MIN: usize = 64;
        let samples = std::env::var_os("LIBERTY_EXPORT_LAG_SAMPLES").map_or(MIN, |value| {
            value
                .to_str()
                .unwrap()
                .parse::<usize>()
                .expect("a sample count")
        });
        assert!(
            (MIN..=1024).contains(&samples) && samples.is_multiple_of(2),
            "LIBERTY_EXPORT_LAG_SAMPLES must be even and in {MIN}..=1024"
        );
        let rows = samples * WINDOW as usize * 3 / (2 * ROW_BYTES);
        Self {
            samples,
            rows,
            payload: "x".repeat(ROW_BYTES),
        }
    }
}

async fn setup(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
    work: &Workload,
) -> (TestServer, AdmissionGates, TestStream) {
    let docs = (0..work.rows)
        .map(|i| {
            json!({"_id": format!("a{i:04}"), "_type": "post", "text": work.payload}).to_string()
        })
        .collect::<Vec<_>>();
    let rows = docs.iter().map(String::as_str).collect::<Vec<_>>();
    let store = store(pool.max_connections(8), &connect, &rows).await;
    let (server, gates) = server_with_gates(store, |state| {
        state.request_limits(RequestLimits {
            export_page_size: NonZeroUsize::new(8).unwrap(),
            ..RequestLimits::DEFAULT
        })
    })
    .await;
    let mut listener = server
        .open_stream(
            HOST,
            "/v2025-02-19/data/listen/d1?query=*%5B_id%3D%3D%22z%22%5D&includeResult=true",
            &[ADMIN],
        )
        .await;
    assert_eq!(next(&mut listener).await.unwrap().0, "welcome");
    commit(
        &server,
        "d1",
        "seedz",
        json!([{"create":{"_id":"z","_type":"post"}}]),
    )
    .await;
    assert_eq!(next(&mut listener).await.unwrap().1, "seedz#z");
    (server, gates, listener)
}

#[sqlx::test]
async fn listener_lag_during_export(pool: PgPoolOptions, connect: PgConnectOptions) {
    let work = Workload::new();
    let (server, gates, mut listener) = setup(pool, connect, &work).await;
    let half = work.samples / 2;
    edits(&server, &mut listener, 0, WARMUP, None).await;
    let mut control = edits(&server, &mut listener, WARMUP, half, None).await;
    let prior = WARMUP + half;

    let (mut client, driver) = http2(&server, WINDOW).await;
    let mut request = get(EXPORT);
    request
        .headers_mut()
        .insert(ADMIN.0, ADMIN.1.parse().unwrap());
    let (response, _) = client.send_request(request, true).unwrap();
    let response = tokio::time::timeout(WAIT, response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut export = Export {
        body: response.into_body(),
        bytes: Vec::new(),
    };
    wait_for_in_use(&gates, GateKind::Export, 1).await;
    let started = Instant::now();
    let loaded = edits(
        &server,
        &mut listener,
        prior,
        work.samples,
        Some(&mut export),
    )
    .await;
    let held = started.elapsed();
    wait_for_in_use(&gates, GateKind::Export, 1).await;
    let bytes = export.finish(prior, &work).await;
    wait_for_in_use(&gates, GateKind::Export, 0).await;
    drop(client);
    tokio::time::timeout(WAIT, driver)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    control.extend(edits(&server, &mut listener, prior + work.samples, half, None).await);
    eprintln!(
        "{} samples per arm, export held {held:?}, {bytes} bytes\ncontrol {}\nexport {}",
        work.samples,
        report(&control),
        report(&loaded)
    );
}

struct Export {
    body: RecvStream,
    bytes: Vec<u8>,
}

impl Export {
    /// Read to a cumulative byte target, then drain the rest after the final edit.
    async fn read_to(&mut self, until: Option<usize>) {
        while until.is_none_or(|limit| self.bytes.len() < limit) {
            let Some(frame) = tokio::time::timeout(WAIT, self.body.data()).await.unwrap() else {
                assert!(until.is_none(), "the export ended during the edits");
                return;
            };
            let data = frame.unwrap();
            self.bytes.extend_from_slice(&data);
            self.body
                .flow_control()
                .release_capacity(data.len())
                .unwrap();
        }
    }

    async fn finish(mut self, revision: usize, work: &Workload) -> usize {
        self.read_to(None).await;
        let mut lines = std::str::from_utf8(&self.bytes).unwrap().lines();
        for row in 0..work.rows {
            let doc: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
            assert_eq!(doc["_id"], format!("a{row:04}"));
            assert_eq!(doc["text"], work.payload);
        }
        let last: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(last["_id"], "z");
        assert_eq!(last["_rev"], format!("change{revision}"));
        assert_eq!(last["n"], revision);
        assert!(lines.next().is_none());
        self.bytes.len()
    }
}

struct Sample {
    ack: Duration,
    event: Duration,
}

async fn edits(
    server: &TestServer,
    listener: &mut TestStream,
    offset: usize,
    count: usize,
    mut export: Option<&mut Export>,
) -> Vec<Sample> {
    let mut samples = Vec::with_capacity(count);
    for i in 1..=count {
        let n = offset + i;
        let txn = format!("change{n}");
        let patch = json!([{"patch":{"id":"z","set":{"n":n}}}]);
        let started = Instant::now();
        let write = async {
            commit(server, "d1", &txn, patch).await;
            started.elapsed()
        };
        let delivery = async {
            let (name, id, data) = next(listener).await.expect("mutation delivered");
            let elapsed = started.elapsed();
            assert_eq!(name, "mutation");
            assert_eq!(id, format!("{txn}#z"));
            assert_eq!(data["transactionId"], txn);
            assert_eq!(data["resultRev"], txn);
            assert_eq!(data["result"]["_rev"], txn);
            assert_eq!(data["result"]["n"], n);
            elapsed
        };
        let read = async {
            if let Some(stream) = &mut export {
                stream.read_to(Some(i * WINDOW as usize)).await;
            }
        };
        let (ack, event, (), ()) = tokio::join!(write, delivery, read, tokio::time::sleep(PACE));
        samples.push(Sample { ack, event });
    }
    samples
}

fn report(samples: &[Sample]) -> String {
    let percentiles = |value: fn(&Sample) -> Duration| {
        let mut times = samples.iter().map(value).collect::<Vec<_>>();
        times.sort_unstable();
        [50, 95, 99, 100].map(|p| times[(p * times.len()).div_ceil(100) - 1].as_micros())
    };
    let early = samples.iter().filter(|s| s.event < s.ack).count();
    format!(
        "p50/p95/p99/max us ack {:?}, SSE {:?}, after ack {:?}, early {early}",
        percentiles(|s| s.ack),
        percentiles(|s| s.event),
        percentiles(|s| s.event.saturating_sub(s.ack))
    )
}
