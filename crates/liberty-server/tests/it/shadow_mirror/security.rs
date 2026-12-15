//! Hostile-source and SSRF/pen-test integration tests for `liberty shadow mirror`:
//! - Refuses plain `http://` on non-loopback host
//! - Refuses loopback without `--allow-loopback`
//! - Refuses 302 redirects without following or leaking bearer token
//! - Fails closed on `reset` SSE event, sets `state = 'failed'`, refuses restart without `--rebaseline`
//! - Refuses poisoned asset `url` pointing to a foreign host (SSRF)
//! - Refuses asset binary with mismatched SHA-1
//! - Refuses oversized SSE line exceeding `max_document_bytes`

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use liberty_core::Limits;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::run_shadow;
use crate::cli::harness::{run_checked, seed, url_of};

#[derive(Clone)]
struct MockState {
    mode: &'static str,
    trap_hit: Arc<AtomicBool>,
    origin: String,
}

async fn spawn_mock(
    mode: &'static str,
) -> (SocketAddr, Arc<AtomicBool>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let trap_hit = Arc::new(AtomicBool::new(false));
    let state = MockState {
        mode,
        trap_hit: Arc::clone(&trap_hit),
        origin: format!("http://127.0.0.1:{}", addr.port()),
    };
    let app = Router::new()
        .route("/{ver}/data/listen/{ds}", get(handle_listen))
        .route("/{ver}/data/export/{ds}", get(handle_export))
        .route("/files/{name}", get(handle_asset))
        .route("/trap", get(handle_trap))
        .with_state(state);
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            tracing::debug!(%err, "mock hostile server stopped");
        }
    });
    (addr, trap_hit, handle)
}

async fn handle_trap(State(state): State<MockState>, _headers: HeaderMap) -> StatusCode {
    state.trap_hit.store(true, Ordering::SeqCst);
    StatusCode::OK
}

async fn handle_listen(State(state): State<MockState>) -> Response {
    match state.mode {
        "redirect" => Response::builder()
            .status(StatusCode::FOUND)
            .header("location", format!("{}/trap", state.origin))
            .body(Body::empty())
            .unwrap(),
        "reset" => {
            let sse =
                "event: welcome\ndata: {\"listenerName\":\"all\"}\n\nevent: reset\ndata: {}\n\n";
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from(sse))
                .unwrap()
        }
        "oversized_sse" => {
            let max_doc = usize::try_from(Limits::DEFAULT.import.max_document_bytes).unwrap();
            let huge = "x".repeat(max_doc * 2 + (64 << 10) + 1024);
            let sse = format!(
                "event: welcome\ndata: {{\"listenerName\":\"all\"}}\n\nevent: mutation\ndata: {{\"blob\":\"{huge}\"}}\n\n"
            );
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from(sse))
                .unwrap()
        }
        _ => {
            // Keep SSE open after welcome so baseline export runs and exercises asset checks.
            let stream = futures_util::stream::once(async {
                Ok::<_, std::io::Error>(axum::body::Bytes::from(
                    "event: welcome\ndata: {\"listenerName\":\"all\"}\n\n",
                ))
            })
            .chain(futures_util::stream::pending());
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(stream))
                .unwrap()
        }
    }
}

async fn handle_export(State(state): State<MockState>) -> Response {
    let sha1 = "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d"; // sha1("hello")
    let body = match state.mode {
        "evil_asset_url" => format!(
            "{{\"_id\":\"file-{sha1}-txt\",\"_type\":\"sanity.fileAsset\",\"_rev\":\"rev1\",\"sha1hash\":\"{sha1}\",\"size\":5,\"url\":\"http://169.254.169.254/latest/meta-data/\"}}\n"
        ),
        "bad_sha1" => format!(
            "{{\"_id\":\"file-{sha1}-txt\",\"_type\":\"sanity.fileAsset\",\"_rev\":\"rev1\",\"sha1hash\":\"{sha1}\",\"size\":5,\"url\":\"{}/files/tampered.txt\"}}\n",
            state.origin
        ),
        _ => String::new(),
    };
    (StatusCode::OK, body).into_response()
}

async fn handle_asset() -> Response {
    (StatusCode::OK, "WRONG").into_response()
}

use futures_util::StreamExt as _;

async fn run_mirror_once(
    db_url: &str,
    source_url: &str,
    extra: &[&str],
    token: Option<&str>,
) -> std::process::Output {
    let mut args = vec![
        "mirror",
        "--project",
        "p1",
        "--dataset",
        "replica",
        "--source-url",
        source_url,
        "--source-dataset",
        "src",
    ];
    args.extend_from_slice(extra);
    args.push("--once");
    run_shadow(db_url, &args, token).await
}

async fn status_stdout(db_url: &str) -> String {
    let out = run_shadow(
        db_url,
        &["status", "--project", "p1", "--dataset", "replica"],
        None,
    )
    .await;
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[sqlx::test(migrations = false)]
async fn refuses_hostile_sources_redirects_resets_ssrf_tampered_sha1_and_oversized_sse(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db_url = url_of(&connect);
    run_checked(&db_url, &["migrate"], None);
    seed(&db_url, "p1", "replica");
    let blob_dir = tempfile::tempdir().unwrap();
    let blob_url = format!("file://{}", blob_dir.path().display());

    // 1. Refuses loopback without --allow-loopback.
    assert!(
        !run_mirror_once(&db_url, "http://127.0.0.1:9", &[], None)
            .await
            .status
            .success()
    );

    // 2. Refuses plain HTTP on non-loopback host even with --allow-loopback.
    assert!(
        !run_mirror_once(
            &db_url,
            "http://93.184.216.34:80",
            &["--allow-loopback"],
            None,
        )
        .await
        .status
        .success()
    );

    // 3. Refuses 302 redirect and NEVER hits /trap (no redirect following or token leak).
    let (redir_addr, trap_hit, h1) = spawn_mock("redirect").await;
    let redir_url = format!("http://127.0.0.1:{}", redir_addr.port());
    let redir_out = run_mirror_once(
        &db_url,
        &redir_url,
        &["--allow-loopback", "--rebaseline"],
        Some("secret-bearer-token-must-not-leak"),
    )
    .await;
    assert!(!redir_out.status.success());
    assert!(
        !trap_hit.load(Ordering::SeqCst),
        "302 redirect must never be followed"
    );
    h1.abort();

    // 4. Fail-closed on SSE `reset`: marks state=failed, refuses restart without --rebaseline.
    let (reset_addr, _, h2) = spawn_mock("reset").await;
    let reset_url = format!("http://127.0.0.1:{}", reset_addr.port());
    assert!(
        !run_mirror_once(
            &db_url,
            &reset_url,
            &["--allow-loopback", "--rebaseline", "--skip-assets"],
            None,
        )
        .await
        .status
        .success()
    );
    let status_text = status_stdout(&db_url).await;
    assert!(status_text.contains("State: Failed"), "{status_text}");

    let restart_blocked = run_mirror_once(
        &db_url,
        &reset_url,
        &["--allow-loopback", "--skip-assets"],
        None,
    )
    .await;
    assert!(!restart_blocked.status.success());
    assert!(String::from_utf8_lossy(&restart_blocked.stderr).contains("--rebaseline"));
    h2.abort();

    // 5. Refuses poisoned asset URL pointing to cloud metadata IP (SSRF).
    let asset_args = [
        "--allow-loopback",
        "--rebaseline",
        "--blob-url",
        blob_url.as_str(),
        "--public-cdn-url",
        "http://cdn.localhost:8080",
    ];
    let (ssrf_addr, _, h3) = spawn_mock("evil_asset_url").await;
    let ssrf_url = format!("http://127.0.0.1:{}", ssrf_addr.port());
    let ssrf_out = run_mirror_once(&db_url, &ssrf_url, &asset_args, None).await;
    assert!(
        !ssrf_out.status.success(),
        "expected failure: stdout={} stderr={}",
        String::from_utf8_lossy(&ssrf_out.stdout),
        String::from_utf8_lossy(&ssrf_out.stderr)
    );
    let st_out = status_stdout(&db_url).await;
    assert!(
        st_out.contains("asset_origin_refused"),
        "expected asset_origin_refused; status={st_out}\nstderr={}",
        String::from_utf8_lossy(&ssrf_out.stderr)
    );
    h3.abort();

    // 6. Refuses asset binary with mismatched SHA-1.
    let (sha_addr, _, h4) = spawn_mock("bad_sha1").await;
    let sha_url = format!("http://127.0.0.1:{}", sha_addr.port());
    assert!(
        !run_mirror_once(&db_url, &sha_url, &asset_args, None)
            .await
            .status
            .success()
    );
    assert!(
        status_stdout(&db_url)
            .await
            .contains("asset_verification_failed")
    );
    h4.abort();

    // 7. Refuses oversized SSE line exceeding max_document_bytes.
    let (big_addr, _, h5) = spawn_mock("oversized_sse").await;
    let big_url = format!("http://127.0.0.1:{}", big_addr.port());
    assert!(
        !run_mirror_once(
            &db_url,
            &big_url,
            &["--allow-loopback", "--rebaseline", "--skip-assets"],
            None,
        )
        .await
        .status
        .success()
    );
    assert!(
        status_stdout(&db_url)
            .await
            .contains("stream_protocol_error")
    );
    h5.abort();
}
