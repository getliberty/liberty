//! Regression tests for M1: forking a populated dataset under a live wildcard
//! (`*`) webhook must sequence baseline batches and advance `webhook_cursors`
//! atomically inside the fork transaction so zero baseline transactions fire as
//! webhook deliveries while subsequent mutations deliver normally.

use std::time::Duration;

use liberty_core::{AclMode, DatasetName, DatasetScope, ProjectId, TransactionId};
use liberty_store::{
    DatasetHandle, ForkDataset, ForkPoint, ManageCatalog, NewDataset, Seq, Store, TenantScope,
};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{assert_durably_sequenced, commit_and_sequence};
use crate::fixture::store;
use crate::manage::tenancy::{instance, issuer, world};

async fn insert_wildcard_webhook(raw: &PgPool, project: &ProjectId) {
    sqlx::query(
        "INSERT INTO public.webhooks (webhook_id, project_id, dataset_name, name, url,
                                      http_method, api_version, rule, created_by, created_at)
         VALUES ('wh-wild', $1, '*', 'all-datasets', 'https://example.test/hook',
                 'POST', 'v2025-02-19', '{}', 'u1', now() - interval '1 hour')",
    )
    .bind(project.as_str())
    .execute(raw)
    .await
    .unwrap();
}

async fn assert_webhook_skips_baseline(store: &Store, tgt: &DatasetHandle) {
    let outbox = store.webhook_outbox();
    let hooked = outbox.hooked_datasets(50).await.unwrap();
    assert!(
        hooked.iter().any(|ds| ds.id == tgt.id),
        "target must appear in hooked_datasets"
    );

    let cursor = outbox
        .lock_cursor(tgt, Duration::from_secs(3600))
        .await
        .unwrap()
        .expect("cursor");
    let seq = cursor.seq();
    assert!(
        seq >= Seq::from(1),
        "webhook cursor must start at baseline head seq, got {seq:?}"
    );
    let baseline = store.follow_log(tgt, seq, 100).await.unwrap();
    assert!(
        baseline.is_empty(),
        "fork baseline transactions must not fire webhooks: {baseline:?}"
    );
    cursor.commit(seq).await.unwrap();
}

async fn assert_fork_webhook_lifecycle(
    store: &Store,
    raw: &PgPool,
    scope: &TenantScope,
    request: &ForkDataset<'_>,
    next_txn: &str,
) {
    let mut tx = store.manage().begin().await.unwrap();
    let forked = ManageCatalog::fork_dataset(&mut tx, scope, request)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(forked.documents_copied, 2);
    assert_durably_sequenced(raw, forked.dataset_id).await;

    let tgt_scope = DatasetScope {
        project: request.project.clone(),
        dataset: request.target.clone(),
    };
    let tgt = store.dataset(&tgt_scope).await.unwrap();
    assert_webhook_skips_baseline(store, &tgt).await;

    commit_and_sequence(
        store,
        raw,
        &tgt_scope,
        next_txn,
        r#"[{"patch":{"id":"post-1","set":{"title":"After fork"}}}]"#,
    )
    .await;

    let cursor = store
        .webhook_outbox()
        .lock_cursor(&tgt, Duration::from_secs(3600))
        .await
        .unwrap()
        .expect("cursor after mutation");
    let entries = store.follow_log(&tgt, cursor.seq(), 100).await.unwrap();
    assert_eq!(
        entries.len(),
        1,
        "expected exactly 1 post-fork mutation: {entries:?}"
    );
    assert_eq!(entries[0].txn.as_str(), next_txn);
    cursor.commit(entries[0].seq).await.unwrap();
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fork_with_live_wildcard_webhook_skips_baseline_and_enqueues_subsequent_mutation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let src_name: DatasetName = "prod".parse().unwrap();
    let src = DatasetScope {
        project: w.a1.clone(),
        dataset: src_name.clone(),
    };

    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::create_dataset(&mut tx, &all, &NewDataset::new(&src, AclMode::Public, "u1"))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    commit_and_sequence(
        &store,
        &raw,
        &src,
        "tx-seed-1",
        r#"[{"create":{"_id":"post-1","_type":"post","title":"One"}},{"create":{"_id":"post-2","_type":"post","title":"Two"}}]"#,
    )
    .await;
    insert_wildcard_webhook(&raw, &w.a1).await;

    let head_tgt: DatasetName = "staging-head".parse().unwrap();
    let head_req = ForkDataset {
        project: &w.a1,
        source: &src_name,
        target: &head_tgt,
        acl: None,
        description: None,
        at: None,
        created_by: "u1",
    };
    assert_fork_webhook_lifecycle(&store, &raw, &all, &head_req, "tx-post-head-fork").await;

    let rev: TransactionId = "tx-seed-1".parse().unwrap();
    let point = ForkPoint::Revision(rev);
    let tt_tgt: DatasetName = "staging-tt".parse().unwrap();
    let tt_req = ForkDataset {
        project: &w.a1,
        source: &src_name,
        target: &tt_tgt,
        acl: None,
        description: None,
        at: Some(&point),
        created_by: "u1",
    };
    assert_fork_webhook_lifecycle(&store, &raw, &all, &tt_req, "tx-post-tt-fork").await;
}
