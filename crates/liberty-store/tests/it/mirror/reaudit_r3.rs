//! Store-level regression tests for Mirror Round 3 re-audit findings:
//! - `M-R3-2`: `promote_mirror` acquires Tier 5 `FOR UPDATE OF m` and `set_mirror_status`
//!   serializes under Tier 0/1/5 so concurrent failure updates cannot race past `!force`.
//! - `L-R3-2`: `set_mirror_status` refuses `MirrorStatus::Bootstrapping` as a target state.

use liberty_store::{
    ManageCatalog, MirrorApplyOutcome, MirrorPromoteOutcome, MirrorStatus, ScopeGrants, StoreError,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::setup::{setup_streaming, txn_input, upsert_op};
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn m_r3_2_promote_serializes_with_set_mirror_status_and_rejects_bootstrapping_target(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let ds = setup_streaming(&store).await;

    // L-R3-2: set_mirror_status refuses Bootstrapping as a target state.
    assert!(matches!(
        store
            .set_mirror_status(&ds, MirrorStatus::Bootstrapping, None)
            .await,
        Err(StoreError::MirrorNotActive(_))
    ));
    assert_eq!(
        store.mirror_state(&ds).await.unwrap().unwrap().state,
        MirrorStatus::Streaming
    );

    // M-R3-2: promote_mirror locks mirror_state FOR UPDATE under Tier 0/1/2/5,
    // so a concurrent set_mirror_status(..., Failed) blocks until promote commits
    // and then fails closed with MirrorNotActive instead of racing past !force.
    let issuer = store.manage().scope_issuer().unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let scope = ManageCatalog::resolve_scope(&issuer, &mut tx, &ScopeGrants::instance())
        .await
        .unwrap();
    let outcome = ManageCatalog::promote_mirror(&mut tx, &scope, &ds.scope, false)
        .await
        .unwrap();
    assert!(matches!(outcome, MirrorPromoteOutcome::Promoted(_)));

    let store_bg = store.clone();
    let ds_bg = ds.clone();
    let bg = tokio::spawn(async move {
        store_bg
            .set_mirror_status(&ds_bg, MirrorStatus::Failed, Some("revision_gap"))
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(
        !bg.is_finished(),
        "set_mirror_status must wait on promote_mirror locks"
    );

    tx.commit().await.unwrap();
    let bg_res = tokio::time::timeout(std::time::Duration::from_secs(5), bg)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(bg_res, Err(StoreError::MirrorNotActive(_))),
        "expected MirrorNotActive after promote committed, got {bg_res:?}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn l2_empty_ops_txn_preserves_last_transaction_id_and_rejects_event_id_mismatch(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let ds = setup_streaming(&store).await;

    let t1 = txn_input(
        "t1",
        "ev-1",
        vec![upsert_op("doc-1", "t1", None, "v1")],
        0,
        false,
    );
    assert_eq!(
        store
            .apply_mirror_transaction(&ds, t1.clone())
            .await
            .unwrap(),
        MirrorApplyOutcome::Applied { documents: 1 }
    );

    let t_sys = txn_input("t-sys", "ev-2", vec![], 0, false);
    assert_eq!(
        store
            .apply_mirror_transaction(&ds, t_sys.clone())
            .await
            .unwrap(),
        MirrorApplyOutcome::Applied { documents: 0 }
    );
    let st = store.mirror_state(&ds).await.unwrap().unwrap();
    assert_eq!(st.last_event_id.as_deref(), Some("ev-2"));
    assert_eq!(st.last_transaction_id.as_deref(), Some("t1"));

    assert_eq!(
        store.apply_mirror_transaction(&ds, t_sys).await.unwrap(),
        MirrorApplyOutcome::AlreadyApplied
    );
    assert!(matches!(
        store.apply_mirror_transaction(&ds, t1).await,
        Err(StoreError::MirrorRevisionGap { .. })
    ));

    let bad_ev = txn_input(
        "t2",
        "ev-2",
        vec![upsert_op("doc-2", "t2", None, "v2")],
        0,
        false,
    );
    assert!(matches!(
        store.apply_mirror_transaction(&ds, bad_ev).await,
        Err(StoreError::MirrorRevisionGap { .. })
    ));
}
