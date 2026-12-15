//! `liberty serve` end to end: a bad blob URL is refused before connecting,
//! and a release scheduled over HTTP is published by the background
//! scheduler before a SIGTERM drains the server cleanly.

use crate::cli::harness::{invoke, prepare};
use std::process::Stdio;
use std::time::{Duration, Instant};

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::process::Command as AsyncCommand;

use super::harness::{ChildGuard, free_loopback_addr, post_action, run_cli, url_of};

/// How far ahead of the schedule request `publishAt` lies. A schedule
/// request that takes longer than this commits an already-due release, which
/// publishes at once (correct, but then an early publish cannot be told apart
/// in that run); the scheduler polls every second, so publishing takes about
/// this long plus one period.
const SCHEDULE_MARGIN: time::Duration = time::Duration::seconds(2);

#[test]
fn serve_rejects_invalid_blob_url_before_connecting() {
    let output = invoke(&[
        "serve",
        "--database-url",
        "postgres://u@127.0.0.1:1/db",
        "--blob-url",
        "ftp://unsupported.example/bucket",
    ]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("LIBERTY_BLOB_URL"),
        "expected LIBERTY_BLOB_URL in stderr:\n{stderr}"
    );
}

#[sqlx::test(migrations = false)]
async fn serve_publishes_scheduled_release_and_shuts_down_cleanly(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    run_cli(
        &url,
        &[
            "user",
            "create",
            "--email",
            "sched@example.test",
            "--name",
            "Scheduler Editor",
            "--id",
            "u-sched",
        ],
        Some("sched-pass-123\n"),
    );
    run_cli(
        &url,
        &[
            "member",
            "add",
            "--project",
            "p1",
            "--user",
            "u-sched",
            "--role",
            "editor",
        ],
        None,
    );

    let addr = free_loopback_addr();
    let dev_token = "sk-dev-scheduler-test-token-0123456789abcdef";
    let mut child = ChildGuard(Some(
        AsyncCommand::new(env!("CARGO_BIN_EXE_liberty"))
            .args([
                "serve",
                "--listen",
                &addr.to_string(),
                "--database-url",
                &url,
                "--blob-url",
                "memory://",
                "--public-cdn-url",
                "https://cdn.example.test",
                "--dev-project",
                "p1",
                "--dev-user-id",
                "u-sched",
                "--dev-user-name",
                "Scheduler Editor",
                "--dev-user-email",
                "sched@example.test",
                "--shutdown-grace-ms",
                "2000",
            ])
            .env_clear()
            .env("LIBERTY_DEV_TOKEN", dev_token)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn liberty serve"),
    ));

    let _stdout = child.wait_ready().await;

    // Create the release and its version, then schedule it through the live
    // HTTP server. `publishAt` is taken after the version exists, so only the
    // schedule request itself runs inside the margin.
    let create = [
        serde_json::json!({
            "actions": [{ "actionType": "sanity.action.release.create", "releaseId": "r-live" }]
        }),
        serde_json::json!({
            "actions": [{
                "actionType": "sanity.action.document.version.create",
                "publishedId": "doc-live",
                "document": {
                    "_id": "versions.r-live.doc-live",
                    "_type": "post",
                    "title": "Live Scheduled Publish"
                }
            }]
        }),
    ];
    for payload in create {
        post_action(addr, dev_token, payload).await;
    }
    let publish_at = (time::OffsetDateTime::now_utc() + SCHEDULE_MARGIN)
        .format(&time::format_description::well_known::Rfc3339)
        .expect("format rfc3339");
    let schedule = serde_json::json!({
        "actions": [{
            "actionType": "sanity.action.release.schedule",
            "releaseId": "r-live",
            "publishAt": publish_at
        }]
    });
    post_action(addr, dev_token, schedule).await;

    // Poll Postgres until the background release scheduler publishes `doc-live`.
    // Whether it was published early is read from the commit itself (its
    // `updated_at` against `publishAt`), not from when this test looks: a
    // look "before publishAt" races the wall clock once the machine is slow.
    let db = pool.connect_with(connect).await.expect("connect test db");
    let publish_deadline = Instant::now() + Duration::from_secs(10);
    let (body, on_or_after_publish_at) = loop {
        let row: Option<(String, bool)> = sqlx::query_as(
            "SELECT body, updated_at >= $1::timestamptz FROM documents WHERE id = 'doc-live'",
        )
        .bind(&publish_at)
        .fetch_optional(&db)
        .await
        .expect("query documents");
        if let Some(row) = row {
            break row;
        }
        assert!(
            Instant::now() < publish_deadline,
            "liberty serve background release scheduler did not publish doc-live in time"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(body.contains("Live Scheduled Publish"), "{body}");
    assert!(
        on_or_after_publish_at,
        "doc-live was published before its publishAt {publish_at}: {body}"
    );

    child.terminate().await;
}
