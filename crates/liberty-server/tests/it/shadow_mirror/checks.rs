//! Reusable assertions for end-to-end mirror replication tests: CDN asset
//! parity (including WebP transform), read-only replica guards, webhook/schedule
//! side-effect suppression, and bounded polling.

use std::net::SocketAddr;
use std::time::Duration;

use liberty_core::{Clock as _, DatasetScope, ReleaseLimits};
use liberty_store::{
    AllowAllScheduledPublish, Store, StoreConfig, StoreOptions, SystemClock,
    run_release_scheduler_once,
};
use serde_json::json;

use super::harness::{DEV_TOKEN, PNG_1X1, http_send, mutate};

pub(super) async fn assert_cdn_asset_parity(
    target_addr: SocketAddr,
    img_path: &str,
    file_path: &str,
    file_payload: &[u8],
) {
    let bearer = format!("Bearer {DEV_TOKEN}");
    let (cdn_png_status, cdn_png) = http_send(
        target_addr,
        "GET",
        "cdn.localhost",
        &format!("/{img_path}"),
        &[("authorization", &bearer)],
        Vec::new(),
    )
    .await;
    assert_eq!(cdn_png_status, 200);
    assert_eq!(cdn_png, PNG_1X1);

    let (cdn_webp_status, cdn_webp) = http_send(
        target_addr,
        "GET",
        "cdn.localhost",
        &format!("/{img_path}?fm=webp&w=1"),
        &[("authorization", &bearer)],
        Vec::new(),
    )
    .await;
    assert_eq!(cdn_webp_status, 200);
    assert!(cdn_webp.starts_with(b"RIFF") && &cdn_webp[8..12] == b"WEBP");

    let (cdn_file_status, cdn_file) = http_send(
        target_addr,
        "GET",
        "cdn.localhost",
        &format!("/{file_path}"),
        &[("authorization", &bearer)],
        Vec::new(),
    )
    .await;
    assert_eq!(cdn_file_status, 200);
    assert_eq!(cdn_file, file_payload);
}

pub(super) async fn assert_replica_read_only(target_addr: SocketAddr, target_db_url: &str) {
    let bearer = format!("Bearer {DEV_TOKEN}");
    let (mut_status, mut_body) = mutate(
        target_addr,
        "replica",
        json!([{"create": {"_id": "illegal", "_type": "post"}}]),
    )
    .await;
    assert_eq!(
        mut_status, 403,
        "expected 403 on mirrored mutate: {mut_body}"
    );

    let (act_status, act_body) = http_send(
        target_addr,
        "POST",
        "p1.localhost",
        "/v2025-02-19/data/actions/replica",
        &[
            ("authorization", &bearer),
            ("content-type", "application/json"),
        ],
        json!({"actions": [{"actionType": "sanity.action.document.publish", "draftId": "drafts.live", "publishedId": "live"}]})
            .to_string()
            .into_bytes(),
    )
    .await;
    assert_eq!(
        act_status,
        403,
        "expected 403 on mirrored actions: {}",
        String::from_utf8_lossy(&act_body)
    );

    let (up_status, up_body) = http_send(
        target_addr,
        "POST",
        "p1.localhost",
        "/v2025-02-19/assets/files/replica",
        &[("authorization", &bearer), ("content-type", "text/plain")],
        b"blocked upload".to_vec(),
    )
    .await;
    assert_eq!(
        up_status,
        403,
        "expected 403 on mirrored asset upload: {}",
        String::from_utf8_lossy(&up_body)
    );

    verify_side_effects_suppressed(target_db_url).await;
}

pub(super) async fn verify_side_effects_suppressed(target_db_url: &str) {
    let store = Store::connect(StoreConfig {
        database_url: liberty_store::DatabaseUrl::new(target_db_url.to_owned()),
        max_connections: 2,
        acquire_timeout: Duration::from_secs(5),
        options: StoreOptions::TEST,
    })
    .await
    .unwrap();
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "replica".parse().unwrap(),
    };
    let ds = store.dataset(&scope).await.unwrap();
    let pool_conn = sqlx::PgPool::connect(target_db_url).await.unwrap();
    sqlx::query(
        "INSERT INTO public.webhooks (webhook_id, project_id, dataset_name, name, url, http_method, api_version, rule, created_by)
         VALUES ('wh-mirror-test', 'p1', 'replica', 'hook', 'https://example.test/hook', 'POST', 'v2025-02-19', '{\"on\":[\"create\"]}', 'u-mirror')",
    )
    .execute(&pool_conn)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.release_schedules (dataset_id, release_id, publish_at, scheduled_by, release_rev)
         VALUES ($1, 'r1', now() - interval '1 minute', 'u-mirror', 'rev1')",
    )
    .bind(ds.id)
    .execute(&pool_conn)
    .await
    .unwrap();
    pool_conn.close().await;

    let hooked = store.webhook_outbox().hooked_datasets(10).await.unwrap();
    assert!(
        hooked.iter().all(|h| h.id != ds.id),
        "mirrored dataset must be excluded from webhook enqueuing"
    );
    let report = run_release_scheduler_once(
        &store,
        ReleaseLimits::DEFAULT,
        &AllowAllScheduledPublish,
        SystemClock.timestamp().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        report.claimed, 0,
        "mirrored dataset release schedule must not be claimed"
    );
}

pub(super) async fn wait_until<F, Fut>(label: &str, timeout: Duration, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if check().await {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {label}"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}
