//! Shared harness for two-server local shadow mirror integration tests.

use std::net::{SocketAddr, TcpListener};
use std::process::{Output, Stdio};
use std::time::Duration;

use axum::body::Body;
use http::Request;
use http_body_util::BodyExt as _;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use sqlx::postgres::PgConnectOptions;
use sqlx::{AssertSqlSafe, Connection as _, PgConnection};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};
use tokio::process::{Child, Command as AsyncCommand};

use crate::cli::harness::{run_checked, seed, url_of};

pub(super) const DEV_TOKEN: &str = "sk-dev-shadow-mirror-test-token-0123456789abcdef";

/// Minimal valid 1x1 red RGB PNG (69 bytes).
pub(super) const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92, 0xef, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

pub(super) struct TwinDb {
    admin_connect: PgConnectOptions,
    name: String,
    pub(super) url: String,
}

impl TwinDb {
    pub(super) async fn create(base: &PgConnectOptions, suffix: &str) -> Self {
        let name = format!("liberty_mirror_{}_{suffix}", std::process::id());
        let mut admin = PgConnection::connect_with(base)
            .await
            .expect("connect admin");
        sqlx::query(AssertSqlSafe(format!(
            r#"DROP DATABASE IF EXISTS "{name}" WITH (FORCE)"#
        )))
        .execute(&mut admin)
        .await
        .expect("drop old twin db");
        sqlx::query(AssertSqlSafe(format!(r#"CREATE DATABASE "{name}""#)))
            .execute(&mut admin)
            .await
            .expect("create twin db");
        admin.close().await.expect("close admin");
        let twin_connect = base.clone().database(&name);
        let url = url_of(&twin_connect);
        run_checked(&url, &["migrate"], None);
        Self {
            admin_connect: base.clone(),
            name,
            url,
        }
    }

    pub(super) async fn cleanup(self) {
        let mut admin = PgConnection::connect_with(&self.admin_connect)
            .await
            .expect("connect admin");
        sqlx::query(AssertSqlSafe(format!(
            r#"DROP DATABASE IF EXISTS "{}" WITH (FORCE)"#,
            self.name
        )))
        .execute(&mut admin)
        .await
        .expect("drop twin db");
        admin.close().await.expect("close admin");
    }
}

pub(super) struct LocalLiberty {
    pub(super) addr: SocketAddr,
    pub(super) _blob_dir: TempDir,
    pub(super) blob_url: String,
    pub(super) cdn_url: String,
    child: Option<Child>,
    _stdout: BufReader<tokio::process::ChildStdout>,
}

impl LocalLiberty {
    pub(super) async fn start(db_url: &str, dataset: &str) -> Self {
        run_checked(db_url, &["migrate"], None);
        seed(db_url, "p1", dataset);
        let blob_dir = tempfile::tempdir().expect("blob tempdir");
        let blob_url = format!("file://{}", blob_dir.path().display());
        let addr = TcpListener::bind("127.0.0.1:0")
            .expect("bind ephemeral port")
            .local_addr()
            .expect("local addr");
        let cdn_url = format!("http://cdn.localhost:{}", addr.port());
        let mut child = AsyncCommand::new(env!("CARGO_BIN_EXE_liberty"))
            .args([
                "serve",
                &format!("--listen={addr}"),
                &format!("--database-url={db_url}"),
                &format!("--blob-url={blob_url}"),
                &format!("--public-cdn-url={cdn_url}"),
                "--cdn-hosts=cdn.localhost",
                "--dev-project=p1",
                "--dev-user-id=u-mirror",
                "--dev-user-name=Mirror Tester",
                "--dev-user-email=mirror@example.test",
                "--shutdown-grace-ms=2000",
            ])
            .env_clear()
            .env("LIBERTY_DEV_TOKEN", DEV_TOKEN)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn liberty serve");
        let mut stdout = BufReader::new(child.stdout.take().expect("stdout piped"));
        wait_listening(&mut stdout, &mut child).await;
        Self {
            addr,
            _blob_dir: blob_dir,
            blob_url,
            cdn_url,
            child: Some(child),
            _stdout: stdout,
        }
    }

    pub(super) fn source_url(&self) -> String {
        format!("http://p1.localhost:{}", self.addr.port())
    }

    pub(super) async fn stop(mut self) {
        if let Some(mut proc) = self.child.take()
            && let Some(raw_pid) = proc.id()
        {
            let pid = Pid::from_raw(i32::try_from(raw_pid).expect("pid")).expect("valid pid");
            if let Err(err) = kill_process(pid, Signal::TERM) {
                tracing::debug!(%err, "source/target server already exited");
            }
            if let Ok(Err(err)) = tokio::time::timeout(Duration::from_secs(5), proc.wait()).await {
                panic!("waiting for server stop failed: {err}");
            }
        }
    }
}

impl Drop for LocalLiberty {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take()
            && let Err(err) = child.start_kill()
            && err.kind() != std::io::ErrorKind::InvalidInput
        {
            tracing::debug!(%err, "failed to kill server child on drop");
        }
    }
}

async fn wait_listening(reader: &mut BufReader<tokio::process::ChildStdout>, child: &mut Child) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut line = String::new();
    let mut logs = String::new();
    loop {
        line.clear();
        match tokio::time::timeout_at(deadline, reader.read_line(&mut line)).await {
            Ok(Ok(n)) if n > 0 => {
                logs.push_str(&line);
                if line.contains("liberty listening") {
                    return;
                }
            }
            other => {
                let mut stderr = String::new();
                if let Some(mut err_pipe) = child.stderr.take()
                    && let Ok(Err(err)) = tokio::time::timeout(
                        Duration::from_secs(1),
                        err_pipe.read_to_string(&mut stderr),
                    )
                    .await
                {
                    stderr = format!("<stderr read error: {err}>");
                }
                panic!("server failed to start ({other:?}):\n{logs}\nstderr:\n{stderr}");
            }
        }
    }
}

pub(super) async fn http_send(
    addr: SocketAddr,
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> (u16, Vec<u8>) {
    let client = Client::builder(TokioExecutor::new()).build_http::<Body>();
    let mut req = Request::builder()
        .method(method)
        .uri(format!("http://{addr}{path}"))
        .header("host", host);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = client
        .request(req.body(Body::from(body)).expect("build req"))
        .await
        .expect("send http request");
    let status = resp.status().as_u16();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("read body")
        .to_bytes()
        .to_vec();
    (status, bytes)
}

pub(super) async fn mutate(addr: SocketAddr, dataset: &str, mutations: Value) -> (u16, Value) {
    let bearer = format!("Bearer {DEV_TOKEN}");
    let (status, body) = http_send(
        addr,
        "POST",
        "p1.localhost",
        &format!("/v2025-02-19/data/mutate/{dataset}?visibility=sync"),
        &[
            ("authorization", &bearer),
            ("content-type", "application/json"),
        ],
        json!({"mutations": mutations}).to_string().into_bytes(),
    )
    .await;
    let parsed: Value = serde_json::from_slice(&body)
        .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&body)}));
    (status, parsed)
}

pub(super) async fn query(addr: SocketAddr, dataset: &str, groq: &str) -> Value {
    let bearer = format!("Bearer {DEV_TOKEN}");
    let encoded = url::form_urlencoded::byte_serialize(groq.as_bytes()).collect::<String>();
    let (status, body) = http_send(
        addr,
        "GET",
        "p1.localhost",
        &format!("/v2025-02-19/data/query/{dataset}?query={encoded}&perspective=raw"),
        &[("authorization", &bearer)],
        Vec::new(),
    )
    .await;
    assert_eq!(
        status,
        200,
        "query failed: {}",
        String::from_utf8_lossy(&body)
    );
    serde_json::from_slice::<Value>(&body).expect("json query result")["result"].clone()
}

pub(super) async fn run_shadow(db_url: &str, args: &[&str], token: Option<&str>) -> Output {
    let mut cmd = AsyncCommand::new(env!("CARGO_BIN_EXE_liberty"));
    cmd.arg("shadow")
        .args(args)
        .args(["--database-url", db_url])
        .env_clear()
        .kill_on_drop(true);
    if let Some(tok) = token {
        cmd.env("LIBERTY_MIRROR_SOURCE_TOKEN", tok);
    }
    cmd.output().await.expect("run liberty shadow")
}

pub(super) fn spawn_shadow_mirror(db_url: &str, args: &[&str], token: Option<&str>) -> Child {
    let mut cmd = AsyncCommand::new(env!("CARGO_BIN_EXE_liberty"));
    cmd.arg("shadow")
        .args(args)
        .args(["--database-url", db_url])
        .env_clear()
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(tok) = token {
        cmd.env("LIBERTY_MIRROR_SOURCE_TOKEN", tok);
    }
    cmd.spawn().expect("spawn shadow mirror")
}
