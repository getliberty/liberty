//! Shared test fixture (`ReleaseLake`) for M5 Task R2 integration tests.

use std::time::{Duration, Instant};

use liberty_core::{AclMode, EvaluationMemory, ReleaseLimits, api_version};
use liberty_mutate::{ArrayKeys, ReleaseAction};
use liberty_store::{
    Author, CommitBody, CommitError, CommitMode, CommitOutcome, CommitRequest, DatasetHandle,
    DatasetPurgeOptions, MutationBatch, ReleaseBatch, Store, StoreOptions,
};
use liberty_value::Value;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture;
use crate::gate::{Gate, Lock};

pub(super) struct ReleaseLake {
    pub(super) store: Store,
    pub(super) ds: DatasetHandle,
    pub(super) db: PgPool,
}

impl ReleaseLake {
    pub(super) async fn new(pool: PgPoolOptions, connect: &PgConnectOptions) -> Self {
        Self::with_limits(pool, connect, &fixture::OPTIONS, ReleaseLimits::DEFAULT).await
    }

    pub(super) async fn with_limits(
        pool: PgPoolOptions,
        connect: &PgConnectOptions,
        options: &StoreOptions,
        limits: ReleaseLimits,
    ) -> Self {
        let store = Store::from_pool(pool.connect_lazy_with(connect.clone()), *options)
            .unwrap()
            .with_release_limits(limits);
        let ds = fixture::dataset(&store, AclMode::Public).await;
        let db = PgPoolOptions::new()
            .max_connections(4)
            .connect_lazy_with(connect.clone());
        Self { store, ds, db }
    }

    pub(super) async fn mutate(
        &self,
        txn: &str,
        mutations: &str,
    ) -> Result<CommitOutcome, CommitError> {
        let Value::Array(items) = mutations.parse().unwrap() else {
            panic!("mutations must be a JSON array");
        };
        let req = CommitRequest {
            txn: txn.parse().unwrap(),
            author: Author::new("u1"),
            body: CommitBody::Mutations(MutationBatch::decode(items).unwrap()),
            mode: CommitMode::Commit,
            array_keys: ArrayKeys::AsSent,
            api_version: api_version!(2025, 2, 19),
            selection_memory: EvaluationMemory::DEFAULT,
            write_grants: liberty_store::WriteGrants::allow_all(),
            selection_access: liberty_store::ReadAccess::All,
        };
        self.store.commit(&self.ds, req).await
    }

    pub(super) async fn release_as(
        &self,
        txn: &str,
        author: &str,
        actions: Vec<ReleaseAction>,
    ) -> Result<CommitOutcome, CommitError> {
        let req = CommitRequest {
            txn: txn.parse().unwrap(),
            author: Author::new(author),
            body: CommitBody::Release(ReleaseBatch::new(actions)),
            mode: CommitMode::Commit,
            array_keys: ArrayKeys::AsSent,
            api_version: api_version!(2025, 2, 19),
            selection_memory: EvaluationMemory::DEFAULT,
            write_grants: liberty_store::WriteGrants::allow_all(),
            selection_access: liberty_store::ReadAccess::All,
        };
        self.store.commit(&self.ds, req).await
    }

    pub(super) async fn release(
        &self,
        txn: &str,
        actions: Vec<ReleaseAction>,
    ) -> Result<CommitOutcome, CommitError> {
        self.release_as(txn, "u1", actions).await
    }

    pub(super) async fn doc(&self, id: &str) -> Option<Value> {
        let body: Option<String> =
            sqlx::query_scalar("SELECT body FROM documents WHERE dataset_id = $1 AND id = $2")
                .bind(self.ds.id)
                .bind(id)
                .fetch_optional(&self.db)
                .await
                .unwrap();
        body.map(|text| Value::from_slice(text.as_bytes()).unwrap())
    }

    pub(super) async fn tombstone(&self) {
        self.store
            .catalog()
            .delete_dataset(&self.ds.scope)
            .await
            .unwrap();
    }

    /// Drain the fixture's rows, then finalize the tombstone (including
    /// the schedule's cascading delete).
    pub(super) async fn purge(&self) {
        let options = DatasetPurgeOptions::default();
        let drain = self
            .store
            .purge_deleted_datasets_once(options)
            .await
            .unwrap();
        assert!(drain.rows_deleted > 0 && drain.more_work);
        let finish = self
            .store
            .purge_deleted_datasets_once(options)
            .await
            .unwrap();
        assert_eq!(finish.datasets_removed, 1);
        assert!(!finish.more_work);
    }

    /// Let the in-flight write finish only once the purge waits for it.
    pub(super) async fn purge_behind(&self, gate: Gate) {
        let writer = Gate::waiter(&self.db, Lock::Gate, || false)
            .await
            .expect("release must reach the gated insert");
        self.tombstone().await;
        let resume = async {
            Gate::waiter(&self.db, Lock::HeldBy(writer), || false)
                .await
                .expect("purge must wait for the release");
            gate.open().await;
        };
        tokio::join!(self.purge(), resume);
    }

    pub(super) async fn wait_sequenced(&self) {
        let start = Instant::now();
        loop {
            let pending: i64 = sqlx::query_scalar(
                "SELECT (SELECT count(*) FROM txn_pending WHERE dataset_id = $1)
                      + (SELECT count(*) FROM sequencer_pending_flush WHERE dataset_id = $1)",
            )
            .bind(self.ds.id)
            .fetch_one(&self.db)
            .await
            .unwrap();
            if pending == 0 {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "sequencer did not drain {pending} pending transactions"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
