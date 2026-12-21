//! What a mirrored batch stores, whatever number of statements it takes:
//! each document's row, and one log entry per transaction naming its
//! documents in id order with the revision each one had.

use liberty_core::AclMode;
use liberty_store::{DatasetHandle, MirrorApplyOutcome, MirrorOp, Store, StoreError};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::setup::{baseline_doc, mirror_cfg, txn_input, upsert_op};
use crate::fixture;

/// Transaction, documents, revisions before, mutations, effects by id.
type Logged = (String, Vec<String>, Vec<String>, i32, Vec<String>);

async fn logged(raw: &PgPool, ds_id: i32) -> Vec<Logged> {
    sqlx::query_as(
        "SELECT i.txn_id, i.doc_ids, i.prev_revs, jsonb_array_length(l.mutations::jsonb),
                ARRAY(SELECT k FROM jsonb_object_keys(l.effects::jsonb) AS k ORDER BY k COLLATE \"C\")
           FROM public.txn_index i JOIN public.txn_log l USING (dataset_id, txn_id)
          WHERE i.dataset_id = $1 ORDER BY i.txn_id COLLATE \"C\"",
    )
    .bind(ds_id)
    .fetch_all(raw)
    .await
    .unwrap()
}

async fn stored(raw: &PgPool, ds_id: i32) -> Vec<(String, String, String)> {
    sqlx::query_as(
        "SELECT id, rev, body::jsonb->>'title' FROM public.documents
          WHERE dataset_id = $1 ORDER BY id COLLATE \"C\"",
    )
    .bind(ds_id)
    .fetch_all(raw)
    .await
    .unwrap()
}

fn entry(txn: &str, docs: &[(&str, &str)]) -> Logged {
    let ids: Vec<String> = docs.iter().map(|(id, _)| (*id).to_owned()).collect();
    let prev = docs.iter().map(|(_, rev)| (*rev).to_owned()).collect();
    let count = i32::try_from(docs.len()).unwrap();
    let mut effects = ids.clone();
    effects.sort();
    (txn.to_owned(), ids, prev, count, effects)
}

fn rows(docs: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    docs.iter()
        .map(|(id, rev, title)| ((*id).to_owned(), (*rev).to_owned(), (*title).to_owned()))
        .collect()
}

/// A streaming replica of six documents in three transactions: `r1` spans
/// both batches, and the second one also brings new revisions.
async fn two_batches(store: &Store) -> DatasetHandle {
    let ds = fixture::dataset(store, AclMode::Public).await;
    store
        .start_mirror_bootstrap(&ds, &mirror_cfg(), false)
        .await
        .unwrap();
    for batch in [
        vec![baseline_doc("c", "r1", "c"), baseline_doc("a", "r1", "a")],
        vec![
            baseline_doc("e", "r2", "e"),
            baseline_doc("b", "r1", "b"),
            baseline_doc("d", "r2", "d"),
            baseline_doc("f", "r3", "f"),
        ],
    ] {
        store.write_mirror_baseline_batch(&ds, batch).await.unwrap();
    }
    store.finish_mirror_baseline(&ds).await.unwrap();
    ds
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_batch_stores_every_document_and_one_entry_per_transaction(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let store = fixture::store(pool, &connect);
    let ds = two_batches(&store).await;
    let baseline = [
        entry("r1", &[("a", ""), ("c", ""), ("b", "")]),
        entry("r2", &[("d", ""), ("e", "")]),
        entry("r3", &[("f", "")]),
    ];
    assert_eq!(logged(&raw, ds.id).await, baseline);

    let delete = |id: &str, rev: &str| MirrorOp::Delete {
        id: id.parse().unwrap(),
        previous_rev: rev.parse().unwrap(),
    };
    let ops = vec![
        upsert_op("g", "t1", None, "created"),
        delete("b", "r1"),
        upsert_op("a", "t1", Some("r1"), "changed"),
        delete("f", "r3"),
    ];
    let outcome = store
        .apply_mirror_transaction(&ds, txn_input("t1", "ev-1", ops, 0, false))
        .await
        .unwrap();
    assert_eq!(outcome, MirrorApplyOutcome::Applied { documents: 4 });
    let changed = rows(&[
        ("a", "t1", "changed"),
        ("c", "r1", "c"),
        ("d", "r2", "d"),
        ("e", "r2", "e"),
        ("g", "t1", "created"),
    ]);
    assert_eq!(stored(&raw, ds.id).await, changed);
    assert_eq!(
        logged(&raw, ds.id).await[3],
        entry("t1", &[("a", "r1"), ("b", "r1"), ("f", "r3"), ("g", "")])
    );

    // One document off its revision: nothing of the transaction is kept.
    let ops = vec![
        upsert_op("c", "t2", Some("r1"), "lost"),
        delete("d", "r9"),
        delete("e", "r2"),
    ];
    let refused = store
        .apply_mirror_transaction(&ds, txn_input("t2", "ev-2", ops, 0, false))
        .await;
    assert!(
        matches!(&refused, Err(StoreError::MirrorRevisionGap { id }) if id == "d"),
        "{refused:?}"
    );
    assert_eq!(stored(&raw, ds.id).await, changed);
}
