//! Store-level integration test verifying per-`doc.rev` baseline `txn_log`
//! entries survive cross-batch merging, historical `document_after` reads, and
//! retention squashing.

use liberty_core::{AclMode, HistoryLimits, TransactionId};
use liberty_store::{MirrorApplyOutcome, run_history_maintenance_once};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::setup::{baseline_doc_at, mirror_cfg, ts, txn_input, upsert_op};
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn c1_baseline_per_rev_txn_log_survives_retention_squash_and_cross_batch_merge(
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
                "doc-a",
                "r-shared",
                "a0",
                "2020-01-01T00:00:00Z",
                "2020-01-01T00:00:00Z",
            )],
        )
        .await
        .unwrap();
    store
        .write_mirror_baseline_batch(
            &ds,
            vec![baseline_doc_at(
                "doc-b",
                "r-shared",
                "b0",
                "2020-01-01T00:00:00Z",
                "2020-01-01T00:00:00Z",
            )],
        )
        .await
        .unwrap();
    store.finish_mirror_baseline(&ds).await.unwrap();

    let mut live_update = txn_input(
        "t-live-1",
        "ev-live-1",
        vec![upsert_op("doc-a", "t-live-1", Some("r-shared"), "a1")],
        0,
        false,
    );
    live_update.committed_at = ts("2020-01-02T00:00:00Z");
    assert_eq!(
        store
            .apply_mirror_transaction(&ds, live_update)
            .await
            .unwrap(),
        MirrorApplyOutcome::Applied { documents: 1 }
    );
    store.flush_sequencer(&ds).await.unwrap();

    let shared_txn: TransactionId = "r-shared".parse().unwrap();
    let shared_seq = store
        .seq_of(&ds, &shared_txn)
        .await
        .unwrap()
        .expect("r-shared must be sequenced");
    let doc_a_base = store
        .document_after(&ds, &"doc-a".parse().unwrap(), shared_seq, &shared_txn)
        .await
        .unwrap()
        .expect("doc-a at baseline");
    assert_eq!(
        doc_a_base
            .get("title")
            .and_then(liberty_value::Value::as_str),
        Some("a0")
    );
    let doc_b_base = store
        .document_after(&ds, &"doc-b".parse().unwrap(), shared_seq, &shared_txn)
        .await
        .unwrap()
        .expect("doc-b at baseline");
    assert_eq!(
        doc_b_base
            .get("title")
            .and_then(liberty_value::Value::as_str),
        Some("b0")
    );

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
        .expect("retention squash must succeed on baseline + live-updated docs");
    assert!(
        report.pruned_transactions >= 2,
        "expected baseline + live txn pruned: {report:?}"
    );
    assert_eq!(
        report.squashed_documents, 2,
        "expected both docs squashed cleanly: {report:?}"
    );
}
