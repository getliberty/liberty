//! Baseline transaction-log invariants for forked datasets (CRITICAL #1):
//! 1. Mutating a forked document and running history retention pruning succeeds
//!    without crashing `squash_transactions` (`StoreError::Effects`).
//! 2. Chaining a second time-travel fork from a forked dataset preserves all
//!    unmodified documents.
//! 3. `documents_at(..., HistoryPoint::LastRevision)` returns unmodified forked
//!    documents cleanly.

use std::time::Duration;

use liberty_core::{AclMode, DatasetName, DatasetScope, DocumentId, HistoryLimits, Timestamp};
use liberty_store::{
    ForkDataset, ForkPoint, HistoryPoint, ManageCatalog, NewDataset, ReadAccess,
    run_history_maintenance_once,
};
use liberty_value::Value;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{assert_durably_sequenced, commit_and_sequence, doc_bodies};
use crate::fixture::store;
use crate::manage::tenancy::{instance, issuer, world};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fork_mutate_and_retention_pruning_succeeds_without_effects_crash(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let src_name: DatasetName = "prod".parse().unwrap();
    let tgt_name: DatasetName = "staging".parse().unwrap();
    let src = DatasetScope {
        project: w.a1.clone(),
        dataset: src_name.clone(),
    };
    let tgt = DatasetScope {
        project: w.a1.clone(),
        dataset: tgt_name.clone(),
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
        "tx-src-1",
        r#"[{"create":{"_id":"post-1","_type":"post","title":"Original"}},{"create":{"_id":"post-2","_type":"post","title":"Untouched"}}]"#,
    )
    .await;

    let mut tx = store.manage().begin().await.unwrap();
    ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &tgt_name,
            acl: None,
            description: None,
            at: None,
            created_by: "u1",
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let tgt_handle = store.dataset(&tgt).await.unwrap();
    assert_durably_sequenced(&raw, tgt_handle.id).await;

    // 1c: `/data/history/{target}/documents/{id}?lastRevision=true` returns unmodified forked docs.
    let unmodified_id: DocumentId = "post-2".parse().unwrap();
    let last_rev_docs = store
        .documents_at(
            &tgt_handle,
            ReadAccess::All,
            std::slice::from_ref(&unmodified_id),
            &HistoryPoint::LastRevision,
        )
        .await
        .unwrap();
    assert_eq!(last_rev_docs.len(), 1);
    assert_eq!(
        last_rev_docs[0].get("title").and_then(Value::as_str),
        Some("Untouched")
    );

    // 1a: Mutate a forked document, age all target log entries past retention, and prune.
    commit_and_sequence(
        &store,
        &raw,
        &tgt,
        "tx-tgt-edit",
        r#"[{"patch":{"id":"post-1","set":{"title":"Edited after fork"}}}]"#,
    )
    .await;

    for sql in [
        "UPDATE public.txn_index SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1",
        "UPDATE public.txn_log SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1",
        "UPDATE public.txn_docs SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1",
    ] {
        sqlx::query(sql)
            .bind(tgt_handle.id)
            .execute(&raw)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO public.dataset_history (dataset_id, retention) VALUES ($1, interval '5 days')",
    )
    .bind(tgt_handle.id)
    .execute(&raw)
    .await
    .unwrap();

    let report = run_history_maintenance_once(
        &store,
        HistoryLimits {
            snapshot_every: None,
            ..HistoryLimits::DEFAULT
        },
    )
    .await
    .expect("retention pruning on forked dataset must not crash squash_transactions");
    assert!(report.pruned_transactions >= 2, "{report:?}");
    assert_eq!(report.squashed_documents, 2, "{report:?}");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn chained_time_travel_fork_preserves_all_unmodified_documents(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let src_name: DatasetName = "prod".parse().unwrap();
    let mid_name: DatasetName = "stage1".parse().unwrap();
    let end_name: DatasetName = "stage2".parse().unwrap();
    let src = DatasetScope {
        project: w.a1.clone(),
        dataset: src_name.clone(),
    };
    let mid = DatasetScope {
        project: w.a1.clone(),
        dataset: mid_name.clone(),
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
        "tx-chain-1",
        r#"[{"create":{"_id":"a","_type":"post","v":1}},{"create":{"_id":"b","_type":"post","v":2}}]"#,
    )
    .await;

    let mut tx = store.manage().begin().await.unwrap();
    ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &mid_name,
            acl: None,
            description: None,
            at: None,
            created_by: "u1",
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mid_handle = store.dataset(&mid).await.unwrap();
    assert_durably_sequenced(&raw, mid_handle.id).await;

    let after_first_fork: time::OffsetDateTime =
        sqlx::query_scalar("SELECT max(committed_at) FROM public.txn_docs WHERE dataset_id = $1")
            .bind(mid_handle.id)
            .fetch_one(&raw)
            .await
            .unwrap();

    tokio::time::sleep(Duration::from_millis(20)).await;
    commit_and_sequence(
        &store,
        &raw,
        &mid,
        "tx-chain-2",
        r#"[{"patch":{"id":"a","set":{"v":99}}}]"#,
    )
    .await;

    let point = ForkPoint::Time(Timestamp::try_from(after_first_fork).unwrap());
    let mut tx = store.manage().begin().await.unwrap();
    let chained = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &mid_name,
            target: &end_name,
            acl: None,
            description: None,
            at: Some(&point),
            created_by: "u1",
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(chained.documents_copied, 2);
    let docs = doc_bodies(&raw, w.a1.as_str(), "stage2").await;
    let ids: Vec<&str> = docs.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["a", "b"]);
    assert!(docs[0].1.contains("\"v\":1"), "{}", docs[0].1);
    assert!(docs[1].1.contains("\"v\":2"), "{}", docs[1].1);
}
