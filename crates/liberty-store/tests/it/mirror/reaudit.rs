//! Store-level regression tests for mirror re-audit findings (H-REAUDIT-2,
//! M-REAUDIT-3, M-REAUDIT-4, C-REAUDIT-1, L-REAUDIT-2).

use liberty_core::{AclMode, EvaluationMemory, HistoryLimits, TransactionId, api_version};
use liberty_mutate::ArrayKeys;
use liberty_store::{
    Author, CommitBody, CommitMode, CommitRequest, ManageCatalog, MirrorPromoteOutcome,
    MirrorStatus, MutationBatch, ReadAccess, ScopeGrants, StoreError, WriteGrants,
    run_history_maintenance_once,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::OffsetDateTime;

use super::setup::{baseline_doc_at, mirror_cfg, setup_streaming};
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn h2_set_mirror_status_never_overwrites_bootstrapping_to_paused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let ds = fixture::dataset(&store, AclMode::Public).await;
    store
        .start_mirror_bootstrap(&ds, &mirror_cfg(), false)
        .await
        .unwrap();

    let err_pause = store
        .set_mirror_status(&ds, MirrorStatus::Paused, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err_pause, StoreError::MirrorNotActive(_)),
        "expected MirrorNotActive when pausing bootstrapping row, got {err_pause:?}"
    );
    let err_stream = store
        .set_mirror_status(&ds, MirrorStatus::Streaming, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err_stream, StoreError::MirrorNotActive(_)),
        "expected MirrorNotActive when streaming bootstrapping row, got {err_stream:?}"
    );
    let state = store.mirror_state(&ds).await.unwrap().unwrap();
    assert_eq!(state.state, MirrorStatus::Bootstrapping);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn m3_ensure_empty_dataset_rejects_deleted_doc_history(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let ds = fixture::dataset(&store, AclMode::Public).await;

    let create_arr = r#"[{"create":{"_id":"temp-doc","_type":"post"}}]"#
        .parse::<liberty_value::Value>()
        .unwrap();
    let liberty_value::Value::Array(create_arr) = create_arr else {
        panic!("expected array");
    };
    let delete_arr = r#"[{"delete":{"id":"temp-doc"}}]"#.parse::<liberty_value::Value>().unwrap();
    let liberty_value::Value::Array(delete_arr) = delete_arr else {
        panic!("expected array");
    };

    for (txn_id, arr) in [("txn-create-1", create_arr), ("txn-delete-1", delete_arr)] {
        let txn: TransactionId = txn_id.parse().unwrap();
        let req = CommitRequest {
            txn,
            author: Author::new("u1"),
            body: CommitBody::Mutations(MutationBatch::decode(arr).unwrap()),
            mode: CommitMode::Commit,
            array_keys: ArrayKeys::AsSent,
            api_version: api_version!(2025, 2, 19),
            selection_memory: EvaluationMemory::DEFAULT,
            write_grants: WriteGrants::allow_all(),
            selection_access: ReadAccess::Nothing,
        };
        store.commit(&ds, req).await.unwrap();
    }
    store.flush_sequencer(&ds).await.unwrap();

    // `documents` is now empty, but `txn_index` / `txn_log` / `txn_seq` are non-empty.
    let err = store
        .start_mirror_bootstrap(&ds, &mirror_cfg(), false)
        .await
        .unwrap_err();
    assert!(
        matches!(err, StoreError::MirrorTargetNotEmpty(_)),
        "dataset with residual history must be rejected without --rebaseline: {err:?}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn m4_baseline_future_updated_at_does_not_stall_retention(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = pool.clone().connect_with(connect.clone()).await.unwrap();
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
                "doc-future",
                "r-future",
                "future-title",
                "2026-01-01T00:00:00Z",
                "2099-01-01T00:00:00Z",
            )],
        )
        .await
        .unwrap();
    store.finish_mirror_baseline(&ds).await.unwrap();

    let (committed_at, db_now): (OffsetDateTime, OffsetDateTime) = sqlx::query_as(
        "SELECT committed_at, now() FROM public.txn_index WHERE dataset_id = $1 AND txn_id = 'r-future'",
    )
    .bind(ds.id)
    .fetch_one(&raw)
    .await
    .unwrap();
    assert!(
        committed_at <= db_now,
        "baseline txn_index.committed_at ({committed_at}) must be <= now() ({db_now})"
    );

    // Document body preserves the source's original `_updatedAt`.
    let body: String = sqlx::query_scalar(
        "SELECT body FROM public.documents WHERE dataset_id = $1 AND id = 'doc-future'",
    )
    .bind(ds.id)
    .fetch_one(&raw)
    .await
    .unwrap();
    assert!(body.contains("2099-01-01T00:00:00Z"));

    sqlx::query(
        "INSERT INTO public.dataset_history (dataset_id, retention) VALUES ($1, interval '0 seconds')
         ON CONFLICT (dataset_id) DO UPDATE SET retention = interval '0 seconds'",
    )
    .bind(ds.id)
    .execute(&raw)
    .await
    .unwrap();

    let report = run_history_maintenance_once(&store, HistoryLimits::DEFAULT)
        .await
        .expect("retention must not fail or stall on future source _updatedAt");
    assert!(
        report.pruned_transactions >= 1,
        "retention must prune baseline txn despite 2099 _updatedAt: {report:?}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn c1_rebootstrap_after_promote_fails_closed_without_wiping_production(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = pool.clone().connect_with(connect.clone()).await.unwrap();
    let store = fixture::store(pool, &connect);
    let ds = setup_streaming(&store).await;
    assert_eq!(
        store
            .mirror_state(&ds)
            .await
            .unwrap()
            .unwrap()
            .last_event_id,
        None
    );

    // Promote the quiet replica to a normal writable production dataset.
    let issuer = store.manage().scope_issuer().unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let scope = ManageCatalog::resolve_scope(&issuer, &mut tx, &ScopeGrants::instance())
        .await
        .unwrap();
    let outcome = ManageCatalog::promote_mirror(&mut tx, &scope, &ds.scope, false)
        .await
        .unwrap();
    assert!(matches!(outcome, MirrorPromoteOutcome::Promoted(_)));
    tx.commit().await.unwrap();

    // Write a post-promote production document.
    store
        .import(
            &ds,
            fixture::source(vec![fixture::doc("prod-doc-1", "")]),
            "prod",
        )
        .await
        .unwrap();

    // Automatic rebootstrap (ExistingActive) MUST fail closed without wiping or resurrecting!
    let err = store
        .start_mirror_rebootstrap(&ds, &mirror_cfg())
        .await
        .unwrap_err();
    assert!(
        matches!(err, StoreError::MirrorNotActive(_)),
        "expected MirrorNotActive after promote, got {err:?}"
    );
    assert!(
        !store.is_mirrored(&ds).await.unwrap(),
        "mirror_state must not be resurrected"
    );
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM public.documents WHERE dataset_id = $1 ORDER BY id")
            .bind(ds.id)
            .fetch_all(&raw)
            .await
            .unwrap();
    assert_eq!(
        ids,
        vec!["doc-0", "prod-doc-1"],
        "post-promote production docs must be untouched"
    );

    // Bootstrapping and Failed mirrors are also refused by ExistingActive rebootstrap.
    store
        .start_mirror_bootstrap(&ds, &mirror_cfg(), true)
        .await
        .unwrap();
    assert!(matches!(
        store.start_mirror_rebootstrap(&ds, &mirror_cfg()).await,
        Err(StoreError::MirrorNotActive(_))
    ));
    store
        .set_mirror_status(&ds, MirrorStatus::Failed, Some("revision_gap"))
        .await
        .unwrap();
    assert!(matches!(
        store.start_mirror_rebootstrap(&ds, &mirror_cfg()).await,
        Err(StoreError::MirrorNotActive(_))
    ));

    // Paused replica IS allowed to rebootstrap cleanly.
    store
        .start_mirror_bootstrap(&ds, &mirror_cfg(), true)
        .await
        .unwrap();
    store.finish_mirror_baseline(&ds).await.unwrap();
    store
        .set_mirror_status(&ds, MirrorStatus::Paused, None)
        .await
        .unwrap();
    let reboot = store
        .start_mirror_rebootstrap(&ds, &mirror_cfg())
        .await
        .unwrap();
    assert_eq!(reboot.state, MirrorStatus::Bootstrapping);
}
