//! Exercise the real transport, tenant scope and revocation without a proxy or a hosted API.

use std::{net::SocketAddr, process::Stdio, time::Duration};

use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncBufReadExt as _, BufReader};

use super::{command, create, liberty, list_json, prepare, url_of};
use crate::background::harness::{ChildGuard, free_loopback_addr};

pub(super) const HOST: &str = "mcp.example.test";

#[tokio::test]
async fn requires_one_transport_and_a_loopback_http_listener() {
    for flags in [
        &["--http", "127.0.0.1:0"][..],
        &["--host", HOST],
        &["--stdio", "--http", "127.0.0.1:0", "--host", HOST],
        &["--http", "0.0.0.0:9000", "--host", HOST],
        &["--http", "127.0.0.1:0", "--host", "*"],
    ] {
        let out = command("postgres://u@127.0.0.1:1/db")
            .arg("--admin")
            .args(flags)
            .output()
            .await
            .unwrap();
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("--host") || err.contains("--http"), "{err}");
    }
}

pub(super) async fn start(db: &str, scope: &[&str]) -> (ChildGuard, SocketAddr) {
    start_at(db, HOST, scope).await
}

pub(super) async fn start_at(db: &str, host: &str, scope: &[&str]) -> (ChildGuard, SocketAddr) {
    let addr = free_loopback_addr();
    let mut child = command(db)
        .args(["--http", &addr.to_string(), "--host", host])
        .args(scope)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if line.contains("MCP listening") {
                return;
            }
        }
        panic!("MCP process exited before binding");
    })
    .await
    .unwrap();
    child.stderr = Some(lines.into_inner().into_inner());
    (ChildGuard(Some(child)), addr)
}

pub(super) fn post(
    addr: SocketAddr,
    host: &str,
    token: Option<&str>,
    params: &Value,
) -> ureq::http::Response<ureq::Body> {
    post_at(addr, "/mcp", host, token, params)
}

/// [`post`] to `target`, a path with an optional query.
pub(super) fn post_at(
    addr: SocketAddr,
    target: &str,
    host: &str,
    token: Option<&str>,
    params: &Value,
) -> ureq::http::Response<ureq::Body> {
    let mut request = ureq::post(&format!("http://{addr}{target}"))
        .header("Host", host)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-11-25");
    if let Some(token) = token {
        request = request.header("Authorization", &format!("Bearer {token}"));
    }
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params});
    request
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .send(body.to_string())
        .unwrap()
}

fn call(addr: SocketAddr, host: &str, token: Option<&str>, project: &str) -> (u16, String) {
    let params = json!({"name":"project_get","arguments":{"project":project}});
    let mut response = post(addr, host, token, &params);
    (
        response.status().as_u16(),
        response.body_mut().read_to_string().unwrap(),
    )
}

#[sqlx::test(migrations = false)]
async fn dedicated_http_checks_each_call_and_keeps_admin_separate(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &["p1", "p2"]);
    let token = create(&db, "p1", "administrator", "http discovery");
    let (project, addr) = start(&db, &["--project", "p1"]).await;
    let (admin, admin_addr) = start(&db, &["--admin"]).await;
    assert_eq!(call(addr, HOST, None, "p1").0, 401);
    assert_eq!(call(admin_addr, HOST, Some(&token), "p1").0, 401);
    assert_eq!(call(addr, "other.test", Some(&token), "p1").0, 403);
    let (status, body) = call(addr, HOST, Some(&token), "p1");
    assert_eq!(status, 200, "{body}");
    let result: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        result["result"]["structuredContent"]["result"]["id"], "p1",
        "{result}"
    );
    let (_, body) = call(addr, HOST, Some(&token), "p2");
    let denied: Value = serde_json::from_str(&body).unwrap();
    assert!(
        denied["error"].is_object() || denied["result"]["isError"] == true,
        "{denied}"
    );
    let list = list_json(&db, "p1");
    let id = list[0]["id"].as_str().unwrap();
    liberty(&db, &["token", "revoke", "--project", "p1", id]);
    assert_eq!(call(addr, HOST, Some(&token), "p1").0, 401);
    project.terminate().await;
    admin.terminate().await;
}
