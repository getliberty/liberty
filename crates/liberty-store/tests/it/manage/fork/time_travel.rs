//! Time-travel dataset fork tests: revision & timestamp reconstruction and
//! fail-closed retention / unknown-revision guarantees.

use std::time::Duration;

use liberty_core::{AclMode, DatasetName, DatasetScope, HistoryLimits, Timestamp};
use liberty_store::{
    ForkDataset, ForkPoint, ManageCatalog, NewDataset, StoreError, run_history_maintenance_once,
};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{commit_and_sequence, doc_bodies};
use crate::fixture::store;
use crate::manage::tenancy::{instance, issuer, world};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn time_travel_fork_reconstructs_history_and_fails_closed_when_pruned(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let src_name: DatasetName = "main".parse().unwrap();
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
        "tt-1",
        r#"[{"create":{"_id":"a","_type":"post","n":1}},{"create":{"_id":"b","_type":"post","n":10}}]"#,
    )
    .await;
    let t1_at: time::OffsetDateTime =
        sqlx::query_scalar("SELECT committed_at FROM public.txn_index WHERE txn_id = 'tt-1'")
            .fetch_one(&raw)
            .await
            .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    commit_and_sequence(
        &store,
        &raw,
        &src,
        "tt-2",
        r#"[{"patch":{"id":"a","set":{"n":2}}},{"delete":{"id":"b"}},{"create":{"_id":"c","_type":"post","n":100}}]"#,
    )
    .await;

    let by_rev: DatasetName = "at-rev".parse().unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let point_rev = ForkPoint::Revision("tt-1".parse().unwrap());
    let forked_rev = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &by_rev,
            acl: None,
            description: None,
            at: Some(&point_rev),
            created_by: "u1",
        },
    )
    .await
    .unwrap();
    assert_eq!(forked_rev.documents_copied, 2);
    assert!(forked_rev.source_seq.is_some());

    let by_time: DatasetName = "at-time".parse().unwrap();
    let point_time = ForkPoint::Time(Timestamp::try_from(t1_at).unwrap());
    let forked_time = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &by_time,
            acl: None,
            description: None,
            at: Some(&point_time),
            created_by: "u1",
        },
    )
    .await
    .unwrap();
    assert_eq!(forked_time.documents_copied, 2);

    let unknown_rev = ForkPoint::Revision("no-such-txn".parse().unwrap());
    let missing_rev = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &"bad-rev".parse().unwrap(),
            acl: None,
            description: None,
            at: Some(&unknown_rev),
            created_by: "u1",
        },
    )
    .await;
    assert!(
        matches!(missing_rev, Err(StoreError::RevisionNotFound(_))),
        "{missing_rev:?}"
    );
    tx.commit().await.unwrap();

    for name in ["at-rev", "at-time"] {
        let docs = doc_bodies(&raw, w.a1.as_str(), name).await;
        let ids: Vec<&str> = docs.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["a", "b"], "{name}");
        assert!(docs[0].1.contains("\"n\":1"), "{name}: {}", docs[0].1);
        assert!(docs[1].1.contains("\"n\":10"), "{name}: {}", docs[1].1);
    }

    let src_id = store.dataset(&src).await.unwrap().id;
    for sql in [
        "UPDATE public.txn_index SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1 AND txn_id = 'tt-1'",
        "UPDATE public.txn_log SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1 AND txn_id = 'tt-1'",
        "UPDATE public.txn_docs SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1 AND txn_id = 'tt-1'",
    ] {
        sqlx::query(sql).bind(src_id).execute(&raw).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO public.dataset_history (dataset_id, retention) VALUES ($1, interval '5 days')",
    )
    .bind(src_id)
    .execute(&raw)
    .await
    .unwrap();
    run_history_maintenance_once(
        &store,
        HistoryLimits {
            snapshot_every: None,
            ..HistoryLimits::DEFAULT
        },
    )
    .await
    .unwrap();

    let mut tx = store.manage().begin().await.unwrap();
    let pruned_ts = ForkPoint::Time(Timestamp::try_from(t1_at - time::Duration::days(10)).unwrap());
    let err_time = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &"pruned-time".parse().unwrap(),
            acl: None,
            description: None,
            at: Some(&pruned_ts),
            created_by: "u1",
        },
    )
    .await;
    assert!(
        matches!(err_time, Err(StoreError::HistoryPruned)),
        "{err_time:?}"
    );

    let err_rev = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &"pruned-rev".parse().unwrap(),
            acl: None,
            description: None,
            at: Some(&point_rev),
            created_by: "u1",
        },
    )
    .await;
    assert!(
        matches!(
            err_rev,
            Err(StoreError::HistoryPruned | StoreError::RevisionNotFound(_))
        ),
        "{err_rev:?}"
    );
    assert!(
        !ManageCatalog::datasets(&mut tx, &all, &w.a1)
            .await
            .unwrap()
            .iter()
            .any(|d| d.name.as_str().starts_with("pruned-") || d.name.as_str() == "bad-rev"),
        "failed time-travel forks must not leave half-created datasets"
    );
}
