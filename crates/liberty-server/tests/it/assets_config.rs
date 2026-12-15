//! Asset storage configuration: blob URL, public CDN URL, CDN host routing,
//! and blob GC startup against the real `liberty` binary (M4 Task A13).

mod cdn;

use crate::cli::harness::{invoke, prepare, url_of};
use std::net::{SocketAddr, TcpListener};
use std::process::Stdio;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};
use tokio::process::{Child, Command as AsyncCommand};

const DEV_TOKEN: &str = "sk-dev-assets-config-test-token-0123456789abcdef";

/// Minimal valid 1x1 red RGB PNG (69 bytes).
const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92, 0xef, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

struct RunningServer {
    addr: SocketAddr,
    child: Option<Child>,
    /// Kept open so the server's stdout pipe never closes with EPIPE while running.
    _stdout: BufReader<tokio::process::ChildStdout>,
    startup_logs: String,
}

impl RunningServer {
    async fn start(url: &str, extra_args: &[&str]) -> Self {
        let addr = TcpListener::bind("127.0.0.1:0")
            .expect("bind ephemeral port")
            .local_addr()
            .expect("local addr");
        let mut child = AsyncCommand::new(env!("CARGO_BIN_EXE_liberty"))
            .args([
                "serve",
                &format!("--listen={addr}"),
                &format!("--database-url={url}"),
                "--dev-project=p1",
                "--dev-user-id=u-assets",
                "--dev-user-name=Assets Tester",
                "--dev-user-email=assets@example.test",
                "--shutdown-grace-ms=2000",
            ])
            .args(extra_args)
            .env_clear()
            .env("LIBERTY_DEV_TOKEN", DEV_TOKEN)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn liberty serve");
        let mut stdout = BufReader::new(child.stdout.take().expect("stdout piped"));
        let startup_logs = wait_for_listening(&mut stdout, &mut child).await;
        Self {
            addr,
            child: Some(child),
            _stdout: stdout,
            startup_logs,
        }
    }

    async fn stop(mut self) {
        let mut proc = self.child.take().expect("child present");
        let raw_pid = proc.id().expect("child still running");
        let pid = Pid::from_raw(i32::try_from(raw_pid).expect("pid fits i32")).expect("valid pid");
        kill_process(pid, Signal::TERM).expect("send SIGTERM");
        let status = tokio::time::timeout(Duration::from_secs(5), proc.wait())
            .await
            .expect("liberty serve exits within 5s")
            .expect("wait on liberty serve");
        assert!(status.success(), "liberty serve exit status: {status:?}");
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take()
            && let Err(err) = child.start_kill()
            && err.kind() != std::io::ErrorKind::InvalidInput
            && !std::thread::panicking()
        {
            panic!("failed to kill liberty serve child: {err}");
        }
    }
}

async fn wait_for_listening(
    reader: &mut BufReader<tokio::process::ChildStdout>,
    child: &mut Child,
) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let (mut logs, mut line) = (String::new(), String::new());
    loop {
        line.clear();
        match tokio::time::timeout_at(deadline, reader.read_line(&mut line)).await {
            Ok(Ok(n)) if n > 0 => {
                logs.push_str(&line);
                if line.contains("liberty listening") {
                    return logs;
                }
            }
            other => {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take()
                    && let Ok(Err(err)) = tokio::time::timeout(
                        Duration::from_secs(1),
                        pipe.read_to_string(&mut stderr),
                    )
                    .await
                {
                    stderr = format!("<stderr error: {err}>");
                }
                panic!("liberty serve failed ({other:?}); logs:\n{logs}\nstderr:\n{stderr}");
            }
        }
    }
}

fn background_workers(logs: &str) -> usize {
    let tail = logs
        .split_once("background_workers=")
        .unwrap_or_else(|| panic!("background_workers missing:\n{logs}"))
        .1;
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    digits
        .parse()
        .unwrap_or_else(|err| panic!("bad background_workers {digits:?}: {err}"))
}

#[test]
fn missing_blob_config_fails_startup_with_actionable_message() {
    let db = "postgres://u@127.0.0.1:1/db";
    for (extra, first, second) in [
        (
            "--blob-url=memory://",
            "LIBERTY_BLOB_URL",
            "LIBERTY_PUBLIC_CDN_URL",
        ),
        (
            "--public-cdn-url=https://cdn.example.test",
            "LIBERTY_PUBLIC_CDN_URL",
            "LIBERTY_BLOB_URL",
        ),
    ] {
        let out = invoke(&["serve", "--database-url", db, extra]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(first) && stderr.contains(second),
            "{stderr}"
        );
    }
}

#[sqlx::test(migrations = false)]
async fn serve_starts_gc_sweeper(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let without = RunningServer::start(&url, &[]).await;
    let without_workers = background_workers(&without.startup_logs);
    let addr = without.addr;
    tokio::task::spawn_blocking(move || {
        let resp = ureq::post(&format!("http://{addr}/v2021-06-07/assets/images/d1"))
            .header("Host", &format!("p1.localhost:{}", addr.port()))
            .header("Authorization", &format!("Bearer {DEV_TOKEN}"))
            .header("Content-Type", "image/png")
            .config()
            .http_status_as_error(false)
            .build()
            .send(PNG_1X1)
            .expect("POST /assets/images/d1");
        assert_eq!(resp.status(), 501);
    })
    .await
    .expect("blocking 501 check");
    without.stop().await;

    let with = RunningServer::start(
        &url,
        &[
            "--blob-url=memory://",
            "--public-cdn-url=https://cdn.example.test",
        ],
    )
    .await;
    assert_eq!(background_workers(&with.startup_logs), without_workers + 1);
    let with_addr = with.addr;
    tokio::task::spawn_blocking(move || {
        assert_eq!(
            ureq::get(&format!("http://{with_addr}/health"))
                .call()
                .expect("GET /health")
                .status(),
            200
        );
    })
    .await
    .expect("blocking health check");
    with.stop().await;
}
