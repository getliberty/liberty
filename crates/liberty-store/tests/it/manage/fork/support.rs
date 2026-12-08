//! Shared commit/sequencing and document inspection helpers for dataset fork tests.

use std::time::Duration;

use liberty_core::DatasetScope;
use liberty_store::{Author, CommitMode, Store};
use sqlx::PgPool;

use crate::commit::fixture::request;

pub(super) async fn commit_and_sequence(
    store: &Store,
    raw: &PgPool,
    ds: &DatasetScope,
    txn: &str,
    mutations: &str,
) {
    let handle = store.dataset(ds).await.unwrap();
    let mut req = request(txn, mutations, CommitMode::Commit);
    req.author = Author::new("u1");
    store.commit(&handle, req).await.unwrap();
    for _ in 0..40 {
        let pending: i64 =
            sqlx::query_scalar("SELECT count(*) FROM public.txn_pending WHERE dataset_id = $1")
                .bind(handle.id)
                .fetch_one(raw)
                .await
                .unwrap();
        if pending == 0 {
            let durable: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM public.txn_seq WHERE dataset_id = $1 AND txn_id = $2
                 AND seq <= (SELECT liberty_write.durable_seq_ceiling($1))",
            )
            .bind(handle.id)
            .bind(txn)
            .fetch_one(raw)
            .await
            .unwrap();
            if durable > 0 {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("transaction {txn} did not become durable");
}

pub(super) async fn doc_bodies(
    pool: &PgPool,
    project: &str,
    dataset: &str,
) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT d.id, d.body
         FROM public.documents d
         JOIN public.live_datasets ds ON ds.dataset_id = d.dataset_id
         WHERE ds.project_id = $1 AND ds.name = $2
         ORDER BY d.id",
    )
    .bind(project)
    .bind(dataset)
    .fetch_all(pool)
    .await
    .unwrap()
}

pub(super) async fn assert_durably_sequenced(raw: &PgPool, dataset_id: i32) {
    let (pending, sequenced): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.txn_pending WHERE dataset_id = $1),
                (SELECT count(*) FROM public.txn_seq WHERE dataset_id = $1
                 AND seq <= (SELECT liberty_write.durable_seq_ceiling($1)))",
    )
    .bind(dataset_id)
    .fetch_one(raw)
    .await
    .unwrap();
    assert_eq!(
        pending, 0,
        "dataset {dataset_id} still has pending transactions"
    );
    assert!(
        sequenced > 0,
        "dataset {dataset_id} baseline fork transactions were not sequenced"
    );
}
