//! End-to-end regression test for C-REAUDIT-1:
//! A quiet-baseline mirror (`last_event_id == None`, `state = 'streaming'`)
//! that is promoted externally while connected or reconnecting MUST NOT
//! resurrect `mirror_state` or wipe post-promote production documents.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::StreamExt as _;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::Notify;

use super::checks::wait_until;
use super::harness::{LocalLiberty, TwinDb, mutate, query, run_shadow, spawn_shadow_mirror};

#[derive(Clone)]
struct QuietSourceState {
    disconnect: Arc<Notify>,
}

async fn spawn_quiet_source() -> (SocketAddr, Arc<Notify>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let disconnect = Arc::new(Notify::new());
    let state = QuietSourceState {
        disconnect: Arc::clone(&disconnect),
    };
    let app = Router::new()
        .route("/{ver}/data/listen/{ds}", get(handle_listen))
        .route("/{ver}/data/export/{ds}", get(handle_export))
        .with_state(state);
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            tracing::debug!(%err, "quiet mock source stopped");
        }
    });
    (addr, disconnect, handle)
}

async fn handle_listen(State(state): State<QuietSourceState>) -> Response {
    let notify = Arc::clone(&state.disconnect);
    let stream = futures_util::stream::once(async {
        Ok::<_, std::io::Error>(Bytes::from(
            "event: welcome\ndata: {\"listenerName\":\"all\"}\n\n",
        ))
    })
    .chain(futures_util::stream::once(async move {
        notify.notified().await;
        Ok::<_, std::io::Error>(Bytes::from(
            "event: disconnect\ndata: {\"reason\":\"test\"}\n\n",
        ))
    }));
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn handle_export() -> Response {
    let line = "{\"_id\":\"doc-0\",\"_type\":\"post\",\"_rev\":\"r0\",\"_createdAt\":\"2026-01-01T00:00:00Z\",\"_updatedAt\":\"2026-01-01T00:00:00Z\",\"title\":\"base\"}\n";
    (StatusCode::OK, line).into_response()
}

#[sqlx::test(migrations = false)]
async fn c_reaudit_1_promoted_quiet_replica_never_wipes_or_resurrects_on_reconnect(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let target_db = TwinDb::create(&connect, "reaudit_c1").await;
    let target = LocalLiberty::start(&target_db.url, "replica").await;
    let (src_addr, disconnect, src_handle) = spawn_quiet_source().await;
    let src_url = format!("http://127.0.0.1:{}", src_addr.port());

    let mut daemon = spawn_shadow_mirror(
        &target_db.url,
        &[
            "mirror",
            "--project",
            "p1",
            "--dataset",
            "replica",
            "--source-url",
            &src_url,
            "--source-dataset",
            "src",
            "--allow-loopback",
            "--skip-assets",
        ],
        None,
    );

    wait_until(
        "quiet replica streaming",
        Duration::from_secs(15),
        || async {
            let out = run_shadow(
                &target_db.url,
                &["status", "--project", "p1", "--dataset", "replica"],
                None,
            )
            .await;
            let text = String::from_utf8_lossy(&out.stdout);
            out.status.success()
                && text.contains("State: Streaming")
                && text.contains("Cursor: absent")
        },
    )
    .await;

    // Promote the quiet replica externally and write a production document.
    let promoted = run_shadow(
        &target_db.url,
        &[
            "promote",
            "--project",
            "p1",
            "--dataset",
            "replica",
            "--confirm",
            "p1/replica",
        ],
        None,
    )
    .await;
    assert!(
        promoted.status.success(),
        "promote failed: {}",
        String::from_utf8_lossy(&promoted.stderr)
    );

    let (status, resp) = mutate(
        target.addr,
        "replica",
        json!([{"create": {"_id": "prod-keep", "_type": "post", "title": "production-data"}}]),
    )
    .await;
    assert_eq!(status, 200, "post-promote write failed: {resp}");

    // Trigger source disconnect -> daemon enters reconnect(), detects promotion, and exits fail-closed!
    disconnect.notify_one();
    let exit = tokio::time::timeout(Duration::from_secs(15), daemon.wait())
        .await
        .expect("daemon must stop promptly after external promotion")
        .unwrap();
    assert!(
        !exit.success(),
        "daemon must exit non-zero when replica is promoted externally"
    );

    // Verify replica was NOT resurrected and production data is 100% intact.
    let st = run_shadow(
        &target_db.url,
        &["status", "--project", "p1", "--dataset", "replica"],
        None,
    )
    .await;
    assert!(
        String::from_utf8_lossy(&st.stdout).contains("not mirrored"),
        "replica must stay promoted: {}",
        String::from_utf8_lossy(&st.stdout)
    );
    assert_eq!(
        query(target.addr, "replica", r#"*[_id == "prod-keep"][0].title"#).await,
        json!("production-data")
    );
    assert_eq!(
        query(target.addr, "replica", r#"*[_id == "doc-0"][0].title"#).await,
        json!("base")
    );

    src_handle.abort();
    target.stop().await;
    target_db.cleanup().await;
}
