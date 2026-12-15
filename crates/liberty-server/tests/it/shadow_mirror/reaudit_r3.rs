//! End-to-end regression test for Mirror Round 3 finding `M-R3-1`:
//! A transient error occurring AFTER `start_mirror_rebootstrap()` wipes the
//! replica during quiet-baseline reconnect MUST fail closed and record
//! `state = 'failed'` with a safe `last_error` category instead of looping into
//! `StateRefused` and leaving `state = 'bootstrapping'` with `last_error = NULL`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::StreamExt as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::Notify;

use super::checks::wait_until;
use super::harness::{LocalLiberty, TwinDb, run_shadow, spawn_shadow_mirror};

#[derive(Clone)]
struct DroppingExportState {
    disconnect: Arc<Notify>,
    export_calls: Arc<AtomicUsize>,
}

async fn spawn_dropping_export_source() -> (SocketAddr, Arc<Notify>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let disconnect = Arc::new(Notify::new());
    let state = DroppingExportState {
        disconnect: Arc::clone(&disconnect),
        export_calls: Arc::new(AtomicUsize::new(0)),
    };
    let app = Router::new()
        .route("/{ver}/data/listen/{ds}", get(handle_drop_listen))
        .route("/{ver}/data/export/{ds}", get(handle_drop_export))
        .with_state(state);
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            tracing::debug!(%err, "dropping export mock source stopped");
        }
    });
    (addr, disconnect, handle)
}

async fn handle_drop_listen(State(state): State<DroppingExportState>) -> Response {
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

async fn handle_drop_export(State(state): State<DroppingExportState>) -> Response {
    let call = state.export_calls.fetch_add(1, Ordering::SeqCst);
    let line = "{\"_id\":\"doc-0\",\"_type\":\"post\",\"_rev\":\"r0\",\"_createdAt\":\"2026-01-01T00:00:00Z\",\"_updatedAt\":\"2026-01-01T00:00:00Z\",\"title\":\"base\"}\n";
    if call == 0 {
        return (StatusCode::OK, line).into_response();
    }
    let stream =
        futures_util::stream::once(async move { Ok::<_, std::io::Error>(Bytes::from(line)) })
            .chain(futures_util::stream::once(async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "simulated mid-export drop",
                ))
            }));
    Response::builder()
        .status(StatusCode::OK)
        .body(Body::from_stream(stream))
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn m_r3_1_reconnect_post_wipe_transient_export_drop_records_failed_not_bootstrapping(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let target_db = TwinDb::create(&connect, "reaudit_m_r3_1").await;
    let target = LocalLiberty::start(&target_db.url, "replica").await;
    let (src_addr, disconnect, src_handle) = spawn_dropping_export_source().await;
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

    disconnect.notify_one();
    let exit = tokio::time::timeout(Duration::from_secs(15), daemon.wait())
        .await
        .expect("daemon must fail closed after post-wipe transient export drop")
        .unwrap();
    assert!(!exit.success(), "daemon must exit non-zero");

    let st = run_shadow(
        &target_db.url,
        &["status", "--project", "p1", "--dataset", "replica"],
        None,
    )
    .await;
    let text = String::from_utf8_lossy(&st.stdout);
    assert!(
        text.contains("State: Failed"),
        "post-wipe transient error must record State: Failed, not leave Bootstrapping:\n{text}"
    );
    assert!(
        text.contains("Last error: source_transport_error"),
        "expected safe transport error category in mirror_state.last_error:\n{text}"
    );

    src_handle.abort();
    target.stop().await;
    target_db.cleanup().await;
}
