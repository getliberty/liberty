//! HTTP requests sent to an isolated production server for the OTLP proof.

use std::net::SocketAddr;
use std::process::Stdio;
use std::time::Duration;

use liberty_auth::DevToken;
use liberty_testkit::{HttpCollector, canary};

use tokio::process::Command;

use super::{ChildGuard, DOCUMENT, TITLE};

pub(super) fn serve(
    url: &str,
    addr: SocketAddr,
    token: &DevToken,
    collector: &HttpCollector,
) -> ChildGuard {
    ChildGuard(Some(
        Command::new(env!("CARGO_BIN_EXE_liberty"))
            .args(["serve", "--listen", &addr.to_string()])
            .env_clear()
            .env("LIBERTY_DATABASE_URL", url)
            .env("LIBERTY_DEV_TOKEN", token.expose())
            .env("LIBERTY_DEV_PROJECT", "p1")
            .env("LIBERTY_DEV_USER_ID", "otel-test")
            .env("LIBERTY_DEV_USER_NAME", "Telemetry Test")
            .env("LIBERTY_DEV_USER_EMAIL", "otel@example.test")
            .env("OTEL_EXPORTER_OTLP_ENDPOINT", collector.url())
            .env("OTEL_TRACES_SAMPLER", "always_on")
            // The store emits database child spans only at debug level.
            .env("RUST_LOG", "liberty=debug")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn liberty serve"),
    ))
}

pub(super) fn exercise(addr: SocketAddr, token: &DevToken) {
    let agent = ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .new_agent();
    let data = format!("http://{addr}/v2025-02-19/data");
    let body =
        serde_json::json!({"mutations":[{"create":{"_id":DOCUMENT,"_type":"post","title":TITLE}}]});
    let mutate = || {
        agent
            .post(format!("{data}/mutate/d1"))
            .header("Host", "p1.localhost")
            .header("Content-Type", "application/json")
    };
    let query = |text: &str| {
        let response = agent
            .get(format!("{data}/query/d1"))
            .header("Host", "p1.localhost")
            .query("query", text)
            .call()
            .expect("query through the production server");
        assert_eq!(response.status(), 200);
        let body = response
            .into_body()
            .read_to_string()
            .expect("read query result");
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["result"].take()
    };
    let denied = mutate().send(body.to_string()).expect("anonymous write");
    assert_eq!(denied.status(), 401);
    let invalid = canary::headers()
        .into_iter()
        .fold(mutate(), |request, (key, value)| request.header(key, value))
        .send(body.to_string())
        .expect("write with invalid credentials");
    assert_eq!(invalid.status(), 401);
    assert_eq!(query("count(*)"), 0);
    let accepted = mutate()
        .header("Authorization", format!("Bearer {}", token.expose()))
        .send(body.to_string())
        .expect("authenticated write");
    assert_eq!(accepted.status(), 200);
    assert_eq!(query(&format!(r#"*[_id == "{DOCUMENT}"][0].title"#)), TITLE);
}

pub(super) const CONSOLE_MARKERS: [&str; 4] = [
    "private-body",
    "private-cookie",
    "private-query",
    crate::console::PRIVATE_ID,
];

pub(super) async fn console(addr: SocketAddr) {
    tokio::task::spawn_blocking(move || {
        let [body, cookie, query, id] = CONSOLE_MARKERS;
        let path = format!("commands/principal.me?secret={query}");
        let result = crate::console::post(
            addr,
            &path,
            &serde_json::json!({"arg": body}).to_string(),
            Some(&format!("secret={cookie}")),
        );
        assert_eq!(result.status(), 401);
        assert_ne!(result.headers()["x-request-id"], id);
    })
    .await
    .unwrap();
}

pub(super) fn assert_private(collector: &HttpCollector, markers: &[&str]) {
    for export in collector.exports() {
        let body = String::from_utf8_lossy(&export.body);
        canary::assert_absent("production OTLP payload", &body);
        for marker in markers {
            assert!(!body.contains(*marker), "sensitive data in OTLP payload");
        }
    }
}
