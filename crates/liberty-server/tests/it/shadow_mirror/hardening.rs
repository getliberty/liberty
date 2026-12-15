//! End-to-end hardening integration tests for `liberty shadow mirror`:
//! - C-1: Baseline + live update + promote preserves `documents.rev == txn_docs.txn_id`
//!   so `/data/history/{ds}/documents/{id}`, `/data/history/{ds}/events/documents/{id}`,
//!   and listener backfill (`Store::document_after`) all succeed with 200 / zero 500s.
//! - H-1: Quiet baseline (`--once` with zero live mutations) restarts cleanly without
//!   `--rebaseline` and catches up subsequent mutations.
//! - H-2: Second concurrent `liberty shadow mirror` daemon on the same dataset is
//!   refused immediately by the session-scoped `MirrorDaemon` lease.
//! - H-5: Promoting a mirrored dataset with an existing project webhook (`*`) advances
//!   `webhook_cursors` to head `seq` so 0 mirrored transactions fire, while 1 new
//!   post-promote mutation fires exactly once.

use std::time::Duration;

use liberty_core::DatasetScope;
use liberty_store::{DatabaseUrl, Store, StoreConfig, StoreOptions};
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::checks::wait_until;
use super::harness::{
    DEV_TOKEN, LocalLiberty, TwinDb, http_send, mutate, query, run_shadow, spawn_shadow_mirror,
};
use crate::cli::harness::url_of;

async fn connect_store(db_url: &str) -> Store {
    Store::connect(StoreConfig {
        database_url: DatabaseUrl::new(db_url.to_owned()),
        max_connections: 2,
        acquire_timeout: Duration::from_secs(5),
        options: StoreOptions::TEST,
    })
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn c1_h1_h2_h5_history_quiet_baseline_daemon_lease_and_no_webhook_storm(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let source_db_url = url_of(&connect);
    let target_db = TwinDb::create(&connect, "hardening").await;
    let source = LocalLiberty::start(&source_db_url, "src").await;
    let target = LocalLiberty::start(&target_db.url, "replica").await;

    // Seed project-wide webhook (`*`) on target BEFORE mirroring (for H-5).
    let raw_target = sqlx::PgPool::connect(&target_db.url).await.unwrap();
    sqlx::query(
        "INSERT INTO public.webhooks (webhook_id, project_id, dataset_name, name, url, http_method, api_version, rule, created_by)
         VALUES ('wh-star-cutover', 'p1', '*', 'star-hook', 'https://example.test/hook', 'POST', 'v2025-02-19', '{\"on\":[\"create\",\"update\"]}', 'u-mirror')",
    )
    .execute(&raw_target)
    .await
    .unwrap();
    raw_target.close().await;

    // 1. Seed source with baseline doc `post-1`.
    let (s, _) = mutate(
        source.addr,
        "src",
        json!([{"create": {"_id": "post-1", "_type": "post", "title": "baseline"}}]),
    )
    .await;
    assert_eq!(s, 200);

    let src_url = source.source_url();
    let base_args = [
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
    ];

    // 2. H-1: Quiet baseline (`--once` with zero live mutations -> Paused, last_event_id = None),
    //    then restart `--once` WITHOUT `--rebaseline` -> must succeed cleanly!
    let mut once_args = base_args.to_vec();
    once_args.push("--once");
    let first = run_shadow(&target_db.url, &once_args, Some(DEV_TOKEN)).await;
    assert!(
        first.status.success(),
        "quiet baseline --once failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let st_quiet = run_shadow(
        &target_db.url,
        &["status", "--project", "p1", "--dataset", "replica"],
        None,
    )
    .await;
    let st_text = String::from_utf8_lossy(&st_quiet.stdout);
    assert!(st_text.contains("State: Paused"), "{st_text}");
    assert!(st_text.contains("Cursor: absent"), "{st_text}");

    let second = run_shadow(&target_db.url, &once_args, Some(DEV_TOKEN)).await;
    assert!(
        second.status.success(),
        "quiet baseline restart without --rebaseline failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );

    // 3. H-2: Start continuous daemon, verify second concurrent daemon is refused immediately!
    let mut daemon = spawn_shadow_mirror(&target_db.url, &base_args, Some(DEV_TOKEN));
    wait_until("daemon streaming", Duration::from_secs(15), || async {
        let out = run_shadow(
            &target_db.url,
            &["status", "--project", "p1", "--dataset", "replica"],
            None,
        )
        .await;
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("State: Streaming")
    })
    .await;

    let racing = run_shadow(&target_db.url, &once_args, Some(DEV_TOKEN)).await;
    assert!(
        !racing.status.success(),
        "second concurrent daemon must be refused"
    );
    assert!(
        String::from_utf8_lossy(&racing.stderr).contains("already running"),
        "expected already running error, got: {}",
        String::from_utf8_lossy(&racing.stderr)
    );

    // 4. Live update on `post-1` so `post-1` has baseline + live history.
    let (s_live, live_resp) = mutate(
        source.addr,
        "src",
        json!([{"patch": {"id": "post-1", "set": {"title": "live-updated"}}}]),
    )
    .await;
    assert_eq!(s_live, 200);
    let live_txn = live_resp["transactionId"].as_str().unwrap().to_owned();

    wait_until("live update synced", Duration::from_secs(15), || async {
        query(target.addr, "replica", r#"*[_id == "post-1"][0].title"#).await
            == json!("live-updated")
    })
    .await;

    // Stop daemon cleanly (L-1 flushes sequencer on pause_cleanly).
    let pid = Pid::from_raw(i32::try_from(daemon.id().unwrap()).unwrap()).unwrap();
    kill_process(pid, Signal::TERM).unwrap();
    let exit = tokio::time::timeout(Duration::from_secs(10), daemon.wait())
        .await
        .expect("daemon stopped on SIGTERM")
        .unwrap();
    assert!(exit.success(), "daemon did not exit 0: {exit:?}");

    // 5. Promote target dataset.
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

    // 6. H-5: Verify webhook cursor sits at head seq (0 mirrored txns to enqueue!).
    let target_store = connect_store(&target_db.url).await;
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "replica".parse().unwrap(),
    };
    let ds = target_store.dataset(&scope).await.unwrap();
    let cursor = target_store
        .webhook_outbox()
        .lock_cursor(&ds, Duration::from_secs(3600))
        .await
        .unwrap()
        .expect("webhook cursor must be unlocked after promote");
    let head_at_promote = cursor.seq();
    let pending_mirrored = target_store
        .follow_log(&ds, head_at_promote, 100)
        .await
        .unwrap();
    assert!(
        pending_mirrored.is_empty(),
        "0 mirrored transactions must be pending for webhooks after promote; found {}",
        pending_mirrored.len()
    );
    cursor.commit(head_at_promote).await.unwrap();

    // 7. Commit 1 post-promote mutation on `post-1` -> webhook log sees ONLY that 1 new txn!
    let (s_post, post_resp) = mutate(
        target.addr,
        "replica",
        json!([{"patch": {"id": "post-1", "set": {"title": "post-promote"}}}]),
    )
    .await;
    assert_eq!(s_post, 200, "post-promote patch failed: {post_resp}");
    let post_txn = post_resp["transactionId"].as_str().unwrap().to_owned();
    target_store.flush_sequencer(&ds).await.unwrap();

    let after_promote_txns = target_store
        .follow_log(&ds, head_at_promote, 100)
        .await
        .unwrap();
    assert_eq!(
        after_promote_txns.len(),
        1,
        "expected exactly 1 post-promote transaction for webhook enqueuing"
    );
    assert_eq!(after_promote_txns[0].txn.as_str(), post_txn);

    // 8. C-1: Verify history documents, history events, and listener backfill (`document_after`)
    //    all succeed with 200 and zero 500s across baseline -> live -> promote!
    let bearer = format!("Bearer {DEV_TOKEN}");
    let (hdoc_status, hdoc_body) = http_send(
        target.addr,
        "GET",
        "p1.localhost",
        &format!("/v2025-02-19/data/history/replica/documents/post-1?revision={live_txn}"),
        &[("authorization", &bearer)],
        Vec::new(),
    )
    .await;
    assert_eq!(
        hdoc_status,
        200,
        "history documents at live mirrored rev failed: {}",
        String::from_utf8_lossy(&hdoc_body)
    );
    let hdoc_json: Value = serde_json::from_slice(&hdoc_body).unwrap();
    assert_eq!(hdoc_json["documents"][0]["title"], json!("live-updated"));

    let (hev_status, hev_body) = http_send(
        target.addr,
        "GET",
        "p1.localhost",
        "/v2025-02-19/data/history/replica/events/documents/post-1",
        &[("authorization", &bearer)],
        Vec::new(),
    )
    .await;
    assert_eq!(
        hev_status,
        200,
        "history events failed: {}",
        String::from_utf8_lossy(&hev_body)
    );
    let hev_json: Value = serde_json::from_slice(&hev_body).unwrap();
    assert!(
        hev_json["events"]["post-1"]
            .as_array()
            .is_some_and(|e| e.len() >= 2),
        "expected non-empty history events for post-1: {hev_json}"
    );

    // Listener backfill (`document_after`) at the live mirrored transaction.
    let live_txn_id = live_txn.parse().unwrap();
    let live_seq = target_store
        .seq_of(&ds, &live_txn_id)
        .await
        .unwrap()
        .expect("live mirrored txn must be sequenced");
    let post_id = "post-1".parse().unwrap();
    let backfilled = target_store
        .document_after(&ds, &post_id, live_seq, &live_txn_id)
        .await
        .expect("document_after backfill must not error")
        .expect("post-1 existed at live mirrored txn");
    assert_eq!(
        backfilled
            .get("title")
            .and_then(liberty_value::Value::as_str),
        Some("live-updated")
    );

    source.stop().await;
    target.stop().await;
    target_db.cleanup().await;
}
