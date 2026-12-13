//! The redaction canary of the export path (security): an `--otlp-headers`
//! value reaches the collector as a header and nothing else — no exported
//! span, metric or log record, no stdout line from parsing, start, serving
//! or shutdown, and not the export's `Debug`. Requests carrying the same
//! canary (bearer token, cookie, GROQ text, dev-login path, a 300-byte
//! `x-request-id`) leave it in no export either. The request paths over a
//! real store are `liberty-api`'s canary
//! (`telemetry_never_carries_content_or_secrets`).

use liberty_api::DEV_PROVIDER;
use liberty_core::Limits;
use liberty_testkit::canary::{self, CANARY};
use liberty_testkit::{offline_builder, spawn_server};

use super::super::logs::LogFormat;
use super::receiver::Collector;
use super::{export, start, subscriber};

/// Requests that carry the canary everywhere a client can put it. Their
/// statuses are not checked: offline, the query and document requests end
/// before parsing (no store); `liberty-api`'s canary drives them through a
/// real store. Its subscriber is the thread's default (the server's tasks
/// run on this current-thread runtime; nothing here uses the blocking
/// pool).
async fn send_the_canary(server: &liberty_testkit::TestServer) {
    for path in [
        format!(
            "/v2025-02-19/data/query/d1?query=*%5Btitle%3D%3D%22{CANARY}%22%5D&%24id=%22{CANARY}%22"
        ),
        format!("/v2025-02-19/data/query/d1?query=*%5B{CANARY}%28"),
        format!("/v2025-02-19/data/doc/d1/{CANARY}"),
        format!("/v2026-11-24/auth/login/{DEV_PROVIDER}/{CANARY}-secret-0123456789"),
    ] {
        server
            .request("GET", "p1.localhost", &path, &canary::headers())
            .await;
    }
}

#[tokio::test]
async fn otlp_headers_reach_the_collector_and_nothing_else() {
    let collector = Collector::answering();
    let header = format!("authorization=Bearer%20{CANARY}");
    // Parsing and starting write lines too: capture them.
    let (quiet, start_lines) = subscriber(LogFormat::Json, "trace", Vec::new());
    let (export, (telemetry, pipeline)) = tracing::dispatcher::with_default(&quiet, || {
        let args = [
            "--otlp-endpoint",
            &collector.url(),
            "--otlp-headers",
            &header,
        ];
        let export = export(&[&args[..], &["--traces-sampler", "always_on"]].concat());
        let started = start(Some(&export), Limits::DEFAULT.telemetry).unwrap();
        (export, started)
    });
    canary::assert_absent("exporter debug output", &format!("{export:?}"));

    let (dispatch, lines) = subscriber(LogFormat::Json, "info,liberty=trace", pipeline.layers());
    let guard = tracing::dispatcher::set_default(&dispatch);
    let server = spawn_server(offline_builder().telemetry(telemetry).build().unwrap()).await;
    send_the_canary(&server).await;
    // The offline requests log nothing at `info`: one record of ours, so the
    // log export (its resource and scope) is checked too.
    tracing::info!("the canary requests are sent");
    server.shutdown().await;
    drop(guard);
    let _shutdown_lines = tracing::dispatcher::set_default(&quiet);
    let report = pipeline.shutdown().await;
    assert!(report.is_clean(), "{report:?}");

    let exports = collector.exports();
    for path in ["/v1/traces", "/v1/metrics", "/v1/logs"] {
        assert!(
            !collector.posted_to(path).is_empty(),
            "nothing posted to {path}"
        );
    }
    let sent = format!("authorization: bearer {}", CANARY.to_lowercase());
    for export in &exports {
        assert!(
            export.headers.contains(&sent),
            "missing configured collector header"
        );
        let body = String::from_utf8_lossy(&export.body);
        canary::assert_absent("OTLP payload", &body);
    }
    for line in start_lines.lines().iter().chain(&lines.lines()) {
        canary::assert_absent("stdout", line);
    }
}
