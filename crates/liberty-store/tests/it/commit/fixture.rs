//! Shared setup of the commit tests: a store with one dataset, requests
//! built from mutation JSON, and reads of what a commit left behind.

use std::time::{Duration, Instant};

use liberty_core::{AclMode, TransactionId};
use liberty_mutate::{Action, ArrayKeys};
use liberty_store::{
    ActionBatch, Author, CommitBody, CommitError, CommitMode, CommitOutcome, CommitRequest,
    DatasetHandle, MutationBatch, Store, StoreOptions,
};
use liberty_value::Value;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture;

/// A store over the test database, its dataset `p1.d1`, and a plain pool
/// for reading tables directly.
pub(crate) struct Lake {
    pub(crate) store: Store,
    pub(crate) ds: DatasetHandle,
    pub(crate) db: PgPool,
}

impl Lake {
    pub(crate) async fn new(pool: PgPoolOptions, connect: &PgConnectOptions) -> Self {
        Self::with_options(pool, connect, &fixture::OPTIONS).await
    }

    /// [`Lake::new`] with `options`.
    pub(crate) async fn with_options(
        pool: PgPoolOptions,
        connect: &PgConnectOptions,
        options: &StoreOptions,
    ) -> Self {
        let store = Store::from_pool(pool.connect_lazy_with(connect.clone()), *options).unwrap();
        let ds = fixture::dataset(&store, AclMode::Public).await;
        let db = PgPoolOptions::new()
            .max_connections(4)
            .connect_lazy_with(connect.clone());
        Self { store, ds, db }
    }

    /// Commits `mutations` (a JSON array) as transaction `txn`.
    pub(crate) async fn commit(
        &self,
        txn: &str,
        mutations: &str,
    ) -> Result<CommitOutcome, CommitError> {
        self.store
            .commit(&self.ds, request(txn, mutations, CommitMode::Commit))
            .await
    }

    /// Commits `actions` as transaction `txn`.
    pub(crate) async fn act(
        &self,
        txn: &str,
        actions: Vec<Action>,
    ) -> Result<CommitOutcome, CommitError> {
        let mut request = request(txn, "[]", CommitMode::Commit);
        request.body = CommitBody::Actions(ActionBatch::new(actions));
        self.store.commit(&self.ds, request).await
    }

    /// The logged mutations of transaction `txn` (`txn_log.mutations`).
    pub(crate) async fn logged_mutations(&self, txn: &str) -> String {
        sqlx::query_scalar("SELECT mutations FROM txn_log WHERE dataset_id = $1 AND txn_id = $2")
            .bind(self.ds.id)
            .bind(txn)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    /// The stored body text of `id`, if it exists.
    pub(crate) async fn body(&self, id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT body FROM documents WHERE dataset_id = $1 AND id = $2")
            .bind(self.ds.id)
            .bind(id)
            .fetch_optional(&self.db)
            .await
            .unwrap()
    }

    /// How many rows of `table` belong to transaction `txn`.
    pub(crate) async fn rows(&self, table: &str, txn: &str) -> i64 {
        let sql = match table {
            "txn_index" => "SELECT count(*) FROM txn_index WHERE dataset_id = $1 AND txn_id = $2",
            "txn_log" => "SELECT count(*) FROM txn_log WHERE dataset_id = $1 AND txn_id = $2",
            "txn_pending" => {
                "SELECT count(*) FROM txn_pending WHERE dataset_id = $1 AND txn_id = $2"
            }
            "txn_seq" => "SELECT count(*) FROM txn_seq WHERE dataset_id = $1 AND txn_id = $2",
            other => panic!("not a transaction table: {other}"),
        };
        sqlx::query_scalar(sql)
            .bind(self.ds.id)
            .bind(txn)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    /// Waits until every committed transaction of the dataset is
    /// sequenced and durably published (nothing pending or awaiting flush),
    /// at most 10 s.
    pub(crate) async fn sequenced(&self) {
        let start = Instant::now();
        loop {
            let remaining: i64 = sqlx::query_scalar(
                "SELECT (SELECT count(*) FROM txn_pending WHERE dataset_id = $1)
                      + (SELECT count(*) FROM sequencer_pending_flush WHERE dataset_id = $1)",
            )
            .bind(self.ds.id)
            .fetch_one(&self.db)
            .await
            .unwrap();
            if remaining == 0 {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{remaining} still pending or awaiting flush"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Another node on the test database: its own store, pool and sequencer
/// (none of the first node's state is shared).
pub(crate) fn node(connect: &PgConnectOptions) -> Store {
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_lazy_with(connect.clone());
    Store::from_pool(pool, fixture::OPTIONS).unwrap()
}

/// The transaction id `id`.
pub(crate) fn txn(id: &str) -> TransactionId {
    id.parse().unwrap()
}

/// A request for `mutations` (a JSON array) as transaction `txn`.
pub(crate) fn request(txn: &str, mutations: &str, mode: CommitMode) -> CommitRequest {
    let items: Value = mutations.parse().unwrap();
    let Value::Array(items) = items else {
        panic!("mutations must be an array: {mutations}")
    };
    CommitRequest {
        txn: txn.parse::<TransactionId>().unwrap(),
        author: Author::new("u1"),
        body: CommitBody::Mutations(MutationBatch::decode(items).unwrap()),
        mode,
        array_keys: ArrayKeys::AsSent,
        api_version: liberty_core::api_version!(2025, 2, 19),
        selection_memory: liberty_core::EvaluationMemory::DEFAULT,
        write_grants: liberty_store::WriteGrants::allow_all(),
        selection_access: liberty_store::ReadAccess::All,
    }
}

/// `(id, operation)` of each result, operation in wire spelling.
pub(crate) fn results(outcome: &CommitOutcome) -> Vec<(String, String)> {
    outcome
        .receipt()
        .results()
        .map(|result| {
            (
                result.id.to_string(),
                format!("{:?}", result.operation).to_lowercase(),
            )
        })
        .collect()
}
