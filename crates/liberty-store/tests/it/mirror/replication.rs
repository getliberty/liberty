//! Mirror replication correctness tests: C-1 retention squash + cross-batch merge,
//! H-1 multi-doc/delete overlap reconciliation, and H-2 daemon lease + cursor
//! monotonicity + active-state / failed protection.

use liberty_core::AclMode;
use liberty_store::{MirrorApplyOutcome, MirrorOp, MirrorStatus, StoreError};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::setup::{baseline_doc_at, mirror_cfg, setup_streaming, txn_input, upsert_op};
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn h1_overlap_reconciles_studio_publish_and_deletes_and_rejects_partial(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let ds = fixture::dataset(&store, AclMode::Public).await;
    store
        .start_mirror_bootstrap(&ds, &mirror_cfg(), false)
        .await
        .unwrap();
    store
        .write_mirror_baseline_batch(
            &ds,
            vec![baseline_doc_at(
                "post-1",
                "t-pub",
                "published",
                "2026-01-01T00:00:00Z",
                "2026-01-02T00:00:00Z",
            )],
        )
        .await
        .unwrap();

    let studio_publish = txn_input(
        "t-pub",
        "ev-pub",
        vec![
            MirrorOp::Delete {
                id: "drafts.post-1".parse().unwrap(),
                previous_rev: "r-draft".parse().unwrap(),
            },
            upsert_op("post-1", "t-pub", Some("r-old"), "published"),
        ],
        0,
        true,
    );
    assert_eq!(
        store
            .apply_mirror_transaction(&ds, studio_publish)
            .await
            .unwrap(),
        MirrorApplyOutcome::OverlapSkipped
    );

    let del_overlap = txn_input(
        "t-del",
        "ev-del",
        vec![MirrorOp::Delete {
            id: "old-doc".parse().unwrap(),
            previous_rev: "r-del".parse().unwrap(),
        }],
        0,
        true,
    );
    assert_eq!(
        store
            .apply_mirror_transaction(&ds, del_overlap)
            .await
            .unwrap(),
        MirrorApplyOutcome::OverlapSkipped
    );

    let partial = txn_input(
        "t-part",
        "ev-part",
        vec![
            upsert_op("post-1", "t-pub", Some("r-old"), "published"),
            upsert_op("new-doc", "t-part", None, "fresh"),
        ],
        0,
        true,
    );
    assert!(matches!(
        store.apply_mirror_transaction(&ds, partial).await,
        Err(StoreError::MirrorRevisionGap { .. })
    ));

    let bad_del = txn_input(
        "t-bad-del",
        "ev-bad-del",
        vec![MirrorOp::Delete {
            id: "missing".parse().unwrap(),
            previous_rev: "r-x".parse().unwrap(),
        }],
        0,
        false,
    );
    assert!(matches!(
        store.apply_mirror_transaction(&ds, bad_del).await,
        Err(StoreError::MirrorRevisionGap { .. })
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn h2_daemon_lease_active_state_cursor_monotonicity_and_failed_protection(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let ds = setup_streaming(&store).await;

    let lease = store.acquire_mirror_lease(&ds).await.unwrap();
    assert!(matches!(
        store.acquire_mirror_lease(&ds).await,
        Err(StoreError::MirrorAlreadyRunning(_))
    ));
    lease.release().await.unwrap();
    store
        .acquire_mirror_lease(&ds)
        .await
        .unwrap()
        .release()
        .await
        .unwrap();

    let t1 = txn_input(
        "t1",
        "ev-1",
        vec![upsert_op("doc-1", "t1", None, "v1")],
        2,
        false,
    );
    assert_eq!(
        store
            .apply_mirror_transaction(&ds, t1.clone())
            .await
            .unwrap(),
        MirrorApplyOutcome::Applied { documents: 1 }
    );
    let t2 = txn_input(
        "t2",
        "ev-2",
        vec![upsert_op("doc-2", "t2", None, "v2")],
        1,
        false,
    );
    assert_eq!(
        store.apply_mirror_transaction(&ds, t2).await.unwrap(),
        MirrorApplyOutcome::Applied { documents: 1 }
    );

    let replay_same = txn_input(
        "t2",
        "ev-2",
        vec![upsert_op("doc-2", "t2", None, "v2")],
        5,
        false,
    );
    assert_eq!(
        store
            .apply_mirror_transaction(&ds, replay_same)
            .await
            .unwrap(),
        MirrorApplyOutcome::AlreadyApplied
    );
    let st = store.mirror_state(&ds).await.unwrap().unwrap();
    assert_eq!(st.assets_synced, 3);
    assert_eq!(st.last_event_id.as_deref(), Some("ev-2"));

    let spoof = txn_input("t2", "ev-spoof", vec![], 0, false);
    assert!(matches!(
        store.apply_mirror_transaction(&ds, spoof).await,
        Err(StoreError::MirrorRevisionGap { .. })
    ));
    assert!(matches!(
        store.apply_mirror_transaction(&ds, t1).await,
        Err(StoreError::MirrorRevisionGap { .. })
    ));
    assert_eq!(
        store
            .mirror_state(&ds)
            .await
            .unwrap()
            .unwrap()
            .last_event_id
            .as_deref(),
        Some("ev-2")
    );

    store
        .set_mirror_status(&ds, MirrorStatus::Paused, None)
        .await
        .unwrap();
    let t3 = txn_input(
        "t3",
        "ev-3",
        vec![upsert_op("doc-3", "t3", None, "v3")],
        0,
        false,
    );
    assert!(matches!(
        store.apply_mirror_transaction(&ds, t3.clone()).await,
        Err(StoreError::MirrorNotActive(_))
    ));

    store
        .set_mirror_status(
            &ds,
            MirrorStatus::Failed,
            Some("revision_gap_rebaseline_required"),
        )
        .await
        .unwrap();
    assert!(matches!(
        store.apply_mirror_transaction(&ds, t3).await,
        Err(StoreError::MirrorNotActive(_))
    ));
    assert!(matches!(
        store
            .set_mirror_status(&ds, MirrorStatus::Paused, None)
            .await,
        Err(StoreError::MirrorNotActive(_))
    ));
    assert!(matches!(
        store
            .set_mirror_status(&ds, MirrorStatus::Streaming, None)
            .await,
        Err(StoreError::MirrorNotActive(_))
    ));
    let failed = store.mirror_state(&ds).await.unwrap().unwrap();
    assert_eq!(failed.state, MirrorStatus::Failed);
    assert_eq!(
        failed.last_error.as_deref(),
        Some("revision_gap_rebaseline_required")
    );
}
