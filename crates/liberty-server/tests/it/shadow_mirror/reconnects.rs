//! Faults that pass on their own never cost a replica its baseline: a
//! stream cut between the events of one transaction, or an asset download
//! the source could not serve just then, is read again from the last
//! committed cursor.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::StreamExt as _;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::checks::wait_until;
use super::harness::{LocalLiberty, TwinDb, query, run_shadow, spawn_shadow_mirror};

const HELLO_SHA1: &str = "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d";

/// A source whose first stream ends inside transaction `t2`, and whose
/// asset host answers 503 until it is said to be up.
#[derive(Clone)]
struct FlakySource {
    assets_up: Arc<AtomicBool>,
    origin: String,
}

async fn spawn_flaky_source() -> (SocketAddr, Arc<AtomicBool>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = FlakySource {
        assets_up: Arc::default(),
        origin: format!("http://{addr}"),
    };
    let assets_up = Arc::clone(&state.assets_up);
    let app = Router::new()
        .route("/{ver}/data/listen/{ds}", get(listen))
        .route("/{ver}/data/export/{ds}", get(export))
        .route("/files/{name}", get(asset))
        .with_state(state);
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            tracing::debug!(%err, "flaky mock source stopped");
        }
    });
    (addr, assets_up, handle)
}

/// Event `at` of `total` of transaction `txn`, creating `id`.
fn created(txn: &str, id: &str, at: u32, total: u32, fields: &serde_json::Value) -> String {
    let mut doc = json!({
        "_id": id, "_type": "post", "_rev": txn,
        "_createdAt": "2026-01-02T00:00:00Z", "_updatedAt": "2026-01-02T00:00:00Z",
    });
    for (key, value) in fields.as_object().unwrap() {
        doc[key] = value.clone();
    }
    let event = json!({
        "eventId": format!("{txn}#{at}"), "documentId": id, "transactionId": txn,
        "transition": "appear", "identity": "u1", "mutations": [], "result": doc,
        "resultRev": txn, "timestamp": "2026-01-02T00:00:00Z",
        "transactionTotalEvents": total, "transactionCurrentEvent": at, "visibility": "query",
    });
    format!("event: mutation\ndata: {event}\n\n")
}

async fn listen(State(source): State<FlakySource>, headers: HeaderMap) -> Response {
    let two = |at, id| created("t2", id, at, 2, &json!({}));
    let file = json!({
        "_type": "sanity.fileAsset", "sha1hash": HELLO_SHA1, "size": 5,
        "url": format!("{}/files/hello.txt", source.origin),
    });
    let three = created("t3", &format!("file-{HELLO_SHA1}-txt"), 1, 1, &file);
    let (hello, events, cut) = match headers.get("last-event-id").map(|id| id.to_str().unwrap()) {
        None => {
            let one = created("t1", "doc-1", 1, 1, &json!({}));
            let hello = "event: welcome\ndata: {\"listenerName\":\"all\"}\n\n";
            (hello, format!("{one}{}event: mutat", two(1, "doc-2")), true)
        }
        Some(cursor) => {
            let hello = "event: welcomeback\ndata: {\"listenerName\":\"all\"}\n\n";
            let missed = match cursor {
                "t1#1" => format!("{}{}{three}", two(1, "doc-2"), two(2, "doc-3")),
                "t2#2" => three,
                _ => String::new(),
            };
            (hello, missed, false)
        }
    };
    let hello = futures_util::stream::once(async move { Ok::<_, std::io::Error>(hello.into()) });
    let events = futures_util::stream::once(async move {
        if cut {
            // After the opening baseline, which a cut stream does fail.
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        Ok(Bytes::from(events))
    });
    let sent = hello.chain(events);
    let body = if cut {
        Body::from_stream(sent)
    } else {
        Body::from_stream(sent.chain(futures_util::stream::pending()))
    };
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(body)
        .unwrap()
}

async fn export() -> &'static str {
    "{\"_id\":\"doc-0\",\"_type\":\"post\",\"_rev\":\"r0\",\"_createdAt\":\"2026-01-01T00:00:00Z\",\"_updatedAt\":\"2026-01-01T00:00:00Z\"}\n"
}

async fn asset(State(source): State<FlakySource>) -> Response {
    if !source.assets_up.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    "hello".into_response()
}

#[sqlx::test(migrations = false)]
async fn a_cut_transaction_and_a_failed_download_are_read_again(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let target_db = TwinDb::create(&connect, "reconnects").await;
    let target = LocalLiberty::start(&target_db.url, "replica").await;
    let (addr, assets_up, source) = spawn_flaky_source().await;
    let source_url = format!("http://{addr}");
    let dataset = ["--project", "p1", "--dataset", "replica"];
    let mut args = vec!["mirror"];
    args.extend(dataset);
    args.extend(["--source-url", &source_url, "--source-dataset", "src"]);
    args.extend(["--allow-loopback", "--blob-url", &target.blob_url]);
    args.extend(["--public-cdn-url", &target.cdn_url]);
    let mut daemon = spawn_shadow_mirror(&target_db.url, &args, None);

    let mut status_args = vec!["status"];
    status_args.extend(dataset);
    let status = async || {
        let status = run_shadow(&target_db.url, &status_args, None).await;
        String::from_utf8_lossy(&status.stdout).into_owned()
    };
    let ids = async || query(target.addr, "replica", "*[]|order(_id)._id").await;

    // The cut transaction arrives whole; the next one waits for its asset,
    // and the status says why.
    let cut = json!(["doc-0", "doc-1", "doc-2", "doc-3"]);
    wait_until("the cut transaction", Duration::from_secs(20), || async {
        ids().await == cut && status().await.contains("Last error: source_http_error")
    })
    .await;
    assert!(status().await.contains("State: Streaming"));

    assets_up.store(true, Ordering::SeqCst);
    let asset_id = format!("file-{HELLO_SHA1}-txt");
    let all = json!(["doc-0", "doc-1", "doc-2", "doc-3", asset_id]);
    wait_until("the asset", Duration::from_secs(20), || async {
        ids().await == all
    })
    .await;
    let after = status().await;
    assert!(after.contains("State: Streaming"), "{after}");
    assert!(!after.contains("Last error"), "{after}");
    assert!(daemon.try_wait().unwrap().is_none(), "the daemon goes on");

    daemon.kill().await.unwrap();
    source.abort();
    target.stop().await;
    target_db.cleanup().await;
}

/// `--once` always ends: a source that stays down pauses the replica, with
/// the reason, and the next run goes on from there.
#[sqlx::test(migrations = false)]
async fn a_single_run_gives_up_on_a_source_that_stays_down(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let target_db = TwinDb::create(&connect, "gives_up").await;
    let target = LocalLiberty::start(&target_db.url, "replica").await;
    let (addr, assets_up, source) = spawn_flaky_source().await;
    let source_url = format!("http://{addr}");
    let dataset = ["--project", "p1", "--dataset", "replica"];
    let mut args = vec!["mirror"];
    args.extend(dataset);
    args.extend(["--source-url", &source_url, "--source-dataset", "src"]);
    args.extend(["--allow-loopback", "--blob-url", &target.blob_url]);
    args.extend(["--public-cdn-url", &target.cdn_url]);
    let mut daemon = spawn_shadow_mirror(&target_db.url, &args, None);
    let cut = json!(["doc-0", "doc-1", "doc-2", "doc-3"]);
    wait_until("the baseline", Duration::from_secs(20), || async {
        query(target.addr, "replica", "*[]|order(_id)._id").await == cut
    })
    .await;
    daemon.kill().await.unwrap();

    // What is left needs the asset, which the source does not serve.
    args.push("--once");
    let run = async || {
        tokio::time::timeout(
            Duration::from_secs(40),
            run_shadow(&target_db.url, &args, None),
        )
        .await
        .expect("a single run ends")
    };

    let refused = run().await;
    assert!(!refused.status.success(), "{refused:?}");
    let mut status_args = vec!["status"];
    status_args.extend(dataset);
    let status = run_shadow(&target_db.url, &status_args, None).await;
    let status = String::from_utf8_lossy(&status.stdout).into_owned();
    assert!(status.contains("State: Paused"), "{status}");
    assert!(status.contains("Last error: source_http_error"), "{status}");

    assets_up.store(true, Ordering::SeqCst);
    let resumed = run().await;
    assert!(resumed.status.success(), "{resumed:?}");
    let ids = query(target.addr, "replica", "*[]|order(_id)._id").await;
    let asset_id = format!("file-{HELLO_SHA1}-txt");
    assert_eq!(ids, json!(["doc-0", "doc-1", "doc-2", "doc-3", asset_id]));

    source.abort();
    target.stop().await;
    target_db.cleanup().await;
}
