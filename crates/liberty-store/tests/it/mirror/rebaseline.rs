//! A rebaseline starts a new log after the old one: positions only grow,
//! and whoever followed the old log is told that it is gone.

use liberty_core::Timestamp;
use liberty_store::{
    DatasetHandle, ForkDataset, ForkPoint, LogError, ManageCatalog, ScopeIssuer, Seq, Store,
    StoreError,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::setup::{baseline_doc, mirror_cfg, setup_streaming, txn_input, upsert_op};
use crate::fixture;
use crate::manage::tenancy::{instance, issuer};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_follower_of_the_old_log_resets_and_positions_keep_growing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let ds = setup_streaming(&store).await;
    let op = upsert_op("doc-0", "t1", Some("r0"), "changed");
    let input = txn_input("t1", "ev-1", vec![op], 0, false);
    store.apply_mirror_transaction(&ds, input).await.unwrap();
    store.flush_sequencer(&ds).await.unwrap();
    let head = store.log_head(&ds).await.unwrap();
    assert_eq!(head.get(), 2);

    store
        .start_mirror_rebootstrap(&ds, &mirror_cfg())
        .await
        .unwrap();
    let docs = vec![
        baseline_doc("doc-1", "r1", "new"),
        baseline_doc("doc-2", "r2", "new"),
    ];
    store.write_mirror_baseline_batch(&ds, docs).await.unwrap();
    store.finish_mirror_baseline(&ds).await.unwrap();

    // Both a caught-up follower and one behind: `doc-0` is gone, and no
    // transaction says so.
    for after in [Seq::ORIGIN, Seq::from(1), head] {
        let read = store.follow_log(&ds, after, 10).await;
        let Err(LogError::Pruned { through, .. }) = read else {
            panic!("after {after:?}: {read:?}");
        };
        let entries = store.follow_log(&ds, through.into(), 10).await.unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|entry| entry.seq > head));
    }

    // The new log is the replica's whole history: a point after it forks,
    // one before the rebaseline is gone.
    let issuer = issuer(&store);
    let old = "2026-01-02T00:00:00Z".parse().unwrap();
    let now = time::OffsetDateTime::now_utc().try_into().unwrap();
    assert!(matches!(
        fork_at(&store, &issuer, &ds, old).await,
        Err(StoreError::HistoryPruned)
    ));
    assert_eq!(fork_at(&store, &issuer, &ds, now).await.unwrap(), 2);
}

/// Forks `ds` as it was at `at`: how many documents it had.
async fn fork_at(
    store: &Store,
    issuer: &ScopeIssuer,
    ds: &DatasetHandle,
    at: Timestamp,
) -> Result<u64, StoreError> {
    let mut tx = store.manage().begin().await.unwrap();
    let scope = instance(issuer, &mut tx).await;
    let request = ForkDataset {
        project: &ds.scope.project,
        source: &ds.scope.dataset,
        target: &"copy".parse().unwrap(),
        acl: None,
        description: None,
        at: Some(&ForkPoint::Time(at)),
        created_by: "u1",
    };
    let forked = ManageCatalog::fork_dataset(&mut tx, &scope, &request).await?;
    tx.commit().await.unwrap();
    Ok(forked.documents_copied)
}
