//! End-to-end two-server local mirror integration test proving:
//! - Baseline + live sync of published docs, drafts, release versions, patches, deletes
//! - Image & file asset binary sync + CDN serving (including WebP/resize transform!)
//! - Read-only replica guard on mutations, actions, asset uploads, webhooks, schedules
//! - Graceful SIGTERM stop -> offline writes on source -> Last-Event-ID / welcomeback resume
//! - Explicit `liberty shadow promote` unlocking production writes

use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::checks::{assert_cdn_asset_parity, assert_replica_read_only, wait_until};
use super::harness::{
    DEV_TOKEN, LocalLiberty, PNG_1X1, TwinDb, http_send, mutate, query, run_shadow,
    spawn_shadow_mirror,
};
use crate::cli::harness::url_of;

#[sqlx::test(migrations = false)]
async fn live_two_server_mirror_replicates_docs_assets_guards_resumes_and_promotes(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let source_db_url = url_of(&connect);
    let target_db = TwinDb::create(&connect, "target").await;
    let source = LocalLiberty::start(&source_db_url, "src").await;
    let target = LocalLiberty::start(&target_db.url, "replica").await;

    // 1. Seed source with published doc, draft, release + version, PNG image, and text file.
    let (status, _) = mutate(
        source.addr,
        "src",
        json!([
            {"create": {"_id": "post-1", "_type": "post", "title": "baseline"}},
            {"create": {"_id": "drafts.post-2", "_type": "post", "title": "draft baseline"}},
            {"create": {"_id": "_.releases.r1", "_type": "system.release", "state": "active", "releaseType": "asap", "metadata": {"title": "Launch"}}},
            {"create": {"_id": "versions.r1.post-1", "_type": "post", "title": "release v1"}}
        ]),
    )
    .await;
    assert_eq!(status, 200);

    let bearer = format!("Bearer {DEV_TOKEN}");
    let (img_status, img_body) = http_send(
        source.addr,
        "POST",
        "p1.localhost",
        "/v2025-02-19/assets/images/src",
        &[("authorization", &bearer), ("content-type", "image/png")],
        PNG_1X1.to_vec(),
    )
    .await;
    assert_eq!(
        img_status,
        200,
        "source image upload: {}",
        String::from_utf8_lossy(&img_body)
    );
    let img_doc = serde_json::from_slice::<Value>(&img_body).unwrap()["document"].clone();
    let img_path = img_doc["path"]
        .as_str()
        .unwrap()
        .replace("/src/", "/replica/");

    let file_payload = b"hello liberty mirrored file payload".to_vec();
    let (file_status, file_body) = http_send(
        source.addr,
        "POST",
        "p1.localhost",
        "/v2025-02-19/assets/files/src?filename=notes.txt",
        &[("authorization", &bearer), ("content-type", "text/plain")],
        file_payload.clone(),
    )
    .await;
    assert_eq!(
        file_status,
        200,
        "source file upload: {}",
        String::from_utf8_lossy(&file_body)
    );
    let file_doc = serde_json::from_slice::<Value>(&file_body).unwrap()["document"].clone();
    let file_path = file_doc["path"]
        .as_str()
        .unwrap()
        .replace("/src/", "/replica/");

    // 2. Start continuous mirror daemon (Source -> Target).
    let src_url = source.source_url();
    let src_cdn = source.cdn_url.clone();
    let target_blob_url = target.blob_url.clone();
    let target_cdn = target.cdn_url.clone();
    let mirror_args = [
        "mirror",
        "--project",
        "p1",
        "--dataset",
        "replica",
        "--source-url",
        &src_url,
        "--source-cdn-url",
        &src_cdn,
        "--source-dataset",
        "src",
        "--allow-loopback",
        "--blob-url",
        &target_blob_url,
        "--public-cdn-url",
        &target_cdn,
    ];
    let mut daemon = spawn_shadow_mirror(&target_db.url, &mirror_args, Some(DEV_TOKEN));

    wait_until("streaming baseline", Duration::from_secs(15), || async {
        let out = run_shadow(
            &target_db.url,
            &["status", "--project", "p1", "--dataset", "replica"],
            None,
        )
        .await;
        let text = String::from_utf8_lossy(&out.stdout);
        out.status.success() && text.contains("State: Streaming") && text.contains("assets")
    })
    .await;

    // 3. Live steady-state mutations on Source: patch, create, draft, delete.
    let (s, _) = mutate(
        source.addr,
        "src",
        json!([
            {"patch": {"id": "post-1", "set": {"title": "updated live"}}},
            {"create": {"_id": "post-live", "_type": "post", "title": "live doc"}},
            {"create": {"_id": "drafts.live", "_type": "post", "title": "live draft"}},
            {"delete": {"id": "drafts.post-2"}}
        ]),
    )
    .await;
    assert_eq!(s, 200);

    wait_until(
        "live mutation convergence",
        Duration::from_secs(15),
        || async {
            query(target.addr, "replica", r#"*[_id == "post-live"][0].title"#).await
                == json!("live doc")
        },
    )
    .await;

    assert_eq!(
        query(target.addr, "replica", r#"*[_id == "post-1"][0].title"#).await,
        json!("updated live")
    );
    assert_eq!(
        query(
            target.addr,
            "replica",
            r#"*[_id == "drafts.live"][0].title"#
        )
        .await,
        json!("live draft")
    );
    assert_eq!(
        query(
            target.addr,
            "replica",
            r#"*[_id == "versions.r1.post-1"][0].title"#
        )
        .await,
        json!("release v1")
    );
    assert_eq!(
        query(target.addr, "replica", r#"*[_id == "drafts.post-2"][0]"#).await,
        Value::Null
    );

    // 4. Asset binary parity on Target CDN + read-only replica guards.
    assert_cdn_asset_parity(target.addr, &img_path, &file_path, &file_payload).await;
    assert_replica_read_only(target.addr, &target_db.url).await;

    // 5. Graceful SIGTERM stop -> offline writes on Source -> resume via Last-Event-ID / welcomeback.
    let pid = Pid::from_raw(i32::try_from(daemon.id().unwrap()).unwrap()).unwrap();
    kill_process(pid, Signal::TERM).unwrap();
    let exit = tokio::time::timeout(Duration::from_secs(10), daemon.wait())
        .await
        .expect("daemon exited on SIGTERM")
        .unwrap();
    assert!(exit.success(), "daemon did not exit 0 cleanly: {exit:?}");

    let status_paused = run_shadow(
        &target_db.url,
        &["status", "--project", "p1", "--dataset", "replica"],
        None,
    )
    .await;
    let paused_text = String::from_utf8_lossy(&status_paused.stdout);
    assert!(paused_text.contains("State: Paused"), "{paused_text}");
    assert!(paused_text.contains("Cursor: present"), "{paused_text}");

    let (s1, _) = mutate(
        source.addr,
        "src",
        json!([{"create": {"_id": "offline-1", "_type": "post", "title": "missed 1"}}]),
    )
    .await;
    let (s2, _) = mutate(
        source.addr,
        "src",
        json!([{"create": {"_id": "offline-2", "_type": "post", "title": "missed 2"}}]),
    )
    .await;
    assert_eq!((s1, s2), (200, 200));

    let mut resume_args = mirror_args.to_vec();
    resume_args.push("--once");
    let resumed = run_shadow(&target_db.url, &resume_args, Some(DEV_TOKEN)).await;
    assert!(
        resumed.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert_eq!(
        query(target.addr, "replica", r#"*[_id == "offline-1"][0].title"#).await,
        json!("missed 1")
    );
    assert_eq!(
        query(target.addr, "replica", r#"*[_id == "offline-2"][0].title"#).await,
        json!("missed 2")
    );

    // 6. Promote cutover: wrong confirmation rejected; valid confirmation unlocks writes!
    let bad_promote = run_shadow(
        &target_db.url,
        &[
            "promote",
            "--project",
            "p1",
            "--dataset",
            "replica",
            "--confirm",
            "p1/wrong",
        ],
        None,
    )
    .await;
    assert!(!bad_promote.status.success());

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
    let after_promote = run_shadow(
        &target_db.url,
        &["status", "--project", "p1", "--dataset", "replica"],
        None,
    )
    .await;
    assert!(String::from_utf8_lossy(&after_promote.stdout).contains("not mirrored"));

    let (ok_status, ok_body) = mutate(
        target.addr,
        "replica",
        json!([{"create": {"_id": "post-cutover", "_type": "post", "title": "writable now"}}]),
    )
    .await;
    assert_eq!(ok_status, 200, "post-promote write failed: {ok_body}");

    source.stop().await;
    target.stop().await;
    target_db.cleanup().await;
}
