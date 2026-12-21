//! Replica write guards and rebaseline hygiene tests (C-2, M-1, H-5, M-4, L-3).

use liberty_core::{AclMode, EvaluationMemory, TransactionId, api_version};
use liberty_mutate::ArrayKeys;
use liberty_store::{
    Author, CommitBody, CommitError, CommitMode, CommitRequest, DEFAULT_ORGANIZATION, ImportMode,
    MirrorApplyOutcome, MutationBatch, ReadAccess, StoreError, ThreadCommitError, ThreadPlan,
    WriteGrants,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::setup::{mirror_cfg, setup_streaming, txn_input};
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn c2_bulk_import_and_import_job_refuse_mirrored_dataset(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = pool.clone().connect_with(connect.clone()).await.unwrap();
    let store = fixture::store(pool, &connect);
    let ds = setup_streaming(&store).await;

    let err = store
        .import(
            &ds,
            fixture::source(vec![fixture::doc("intruder", "")]),
            "seed",
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, StoreError::ReadOnlyMirrorReplica(_)),
        "got {err:?}"
    );

    for mode in [ImportMode::CreateOrReplace, ImportMode::CreateIfNotExists] {
        let err = store.import_job(&ds, mode, None).await.unwrap_err();
        assert!(
            matches!(err, StoreError::ReadOnlyMirrorReplica(_)),
            "mode {mode:?}: {err:?}"
        );
    }

    let ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM public.documents WHERE dataset_id = $1 ORDER BY id")
            .bind(ds.id)
            .fetch_all(&raw)
            .await
            .unwrap();
    assert_eq!(ids, vec!["doc-0"]);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn m1_h5_l3_non_empty_guard_rebaseline_wipe_and_empty_ops_txn(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = pool.clone().connect_with(connect.clone()).await.unwrap();
    let store = fixture::store(pool, &connect);
    let ds = fixture::dataset(&store, AclMode::Public).await;

    store
        .import(
            &ds,
            fixture::source(vec![fixture::doc("existing", "")]),
            "seed",
        )
        .await
        .unwrap();
    assert!(matches!(
        store
            .start_mirror_bootstrap(&ds, &mirror_cfg(), false)
            .await,
        Err(StoreError::MirrorTargetNotEmpty(_))
    ));
    assert!(!store.is_mirrored(&ds).await.unwrap());

    sqlx::query("INSERT INTO public.webhook_cursors (dataset_id, seq) VALUES ($1, 5)")
        .bind(ds.id)
        .execute(&raw)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.history_retention (dataset_id, pruned_through_seq) VALUES ($1, 2)",
    )
    .bind(ds.id)
    .execute(&raw)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.sequencer_pending_flush (dataset_id, lo_seq, hi_seq) VALUES ($1, 1, 2)",
    )
    .bind(ds.id)
    .execute(&raw)
    .await
    .unwrap();
    let _job = store
        .import_job(&ds, ImportMode::CreateOrReplace, None)
        .await
        .unwrap();

    store
        .start_mirror_bootstrap(&ds, &mirror_cfg(), true)
        .await
        .unwrap();
    for (table, sql) in [
        (
            "webhook_cursors",
            "SELECT count(*) FROM public.webhook_cursors WHERE dataset_id = $1",
        ),
        (
            "sequencer_pending_flush",
            "SELECT count(*) FROM public.sequencer_pending_flush WHERE dataset_id = $1",
        ),
        (
            "import_jobs",
            "SELECT count(*) FROM public.import_jobs WHERE dataset_id = $1",
        ),
        (
            "documents",
            "SELECT count(*) FROM public.documents WHERE dataset_id = $1",
        ),
    ] {
        let count: i64 = sqlx::query_scalar(sql)
            .bind(ds.id)
            .fetch_one(&raw)
            .await
            .unwrap();
        assert_eq!(count, 0, "stale rows remained in {table} after rebaseline");
    }

    // The watermark stays, past everything the old log gave out.
    let watermark: i64 = sqlx::query_scalar(
        "SELECT pruned_through_seq FROM public.history_retention WHERE dataset_id = $1",
    )
    .bind(ds.id)
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(watermark, 3);

    store.finish_mirror_baseline(&ds).await.unwrap();
    let empty_txn = txn_input("t-sys", "ev-sys", vec![], 0, false);
    assert_eq!(
        store
            .apply_mirror_transaction(&ds, empty_txn)
            .await
            .unwrap(),
        MirrorApplyOutcome::Applied { documents: 0 }
    );
    assert_eq!(
        store
            .mirror_state(&ds)
            .await
            .unwrap()
            .unwrap()
            .last_event_id
            .as_deref(),
        Some("ev-sys")
    );
    let logged: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.txn_log WHERE dataset_id = $1 AND txn_id = 't-sys'",
    )
    .bind(ds.id)
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(
        logged, 0,
        "empty-ops mirror txn must not insert into txn_log"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn m4_collaboration_commits_refuse_mirrored_scope_inside_tx(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let ds = setup_streaming(&store).await;
    let handle = store
        .collaboration()
        .ensure(&DEFAULT_ORGANIZATION)
        .await
        .unwrap();

    let txn: TransactionId = "txn-collab-mirror-guard".parse().unwrap();
    let liberty_value::Value::Array(arr) =
        r#"[{"create":{"_id":"c-1","_type":"comment"}}]"#.parse::<liberty_value::Value>().unwrap()
    else {
        panic!("expected array");
    };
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
    let err = store
        .commit_collaboration(&handle, &ds.scope, req)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CommitError::Store(StoreError::ReadOnlyMirrorReplica(_))
        ),
        "got {err:?}"
    );

    let err = store
        .commit_collaboration_thread::<&'static str, _>(&handle, &ds.scope, "c-1", false, |_| {
            ThreadPlan::NoOp
        })
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            ThreadCommitError::Commit(CommitError::Store(StoreError::ReadOnlyMirrorReplica(_)))
        ),
        "got {err:?}"
    );
}
