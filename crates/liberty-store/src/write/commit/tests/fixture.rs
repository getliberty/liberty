//! Shared setup of the commit step tests: a store with one dataset and a
//! writer whose steps a test runs one by one.

use std::sync::Arc;

use liberty_core::{AclMode, DatasetScope, ReleaseLimits};
use liberty_mutate::ArrayKeys;
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::catalog::{DatasetHandle, NewProject};
use crate::config::StoreOptions;
use crate::documents::ReadAccess;
use crate::log::Sequencer;
use crate::store::Store;
use crate::write::commit::writer::Writer;
use crate::write::{
    Author, CommitBody, CommitMode, CommitRequest, GrantAuthorizer, MutationBatch, WriteGrants,
    WritePool,
};

/// The store options of these tests: the shared test options.
pub(crate) const OPTIONS: StoreOptions = StoreOptions::TEST;

/// A store with dataset `p1.d1`, and a second writer over the same
/// database whose steps the test runs one by one.
pub(crate) async fn lake(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
) -> (Store, Writer, DatasetHandle) {
    let store = Store::from_pool(pool.clone().connect_lazy_with(connect.clone()), OPTIONS).unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            "p1".parse().unwrap(),
            "P1".to_owned(),
        ))
        .await
        .unwrap();
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let ds = store.dataset(&scope).await.unwrap();
    let read_pool = crate::pool::TrackedPool::new(
        pool.clone().connect_lazy_with(connect.clone()),
        crate::pool::PRIMARY_POOL_NAME,
    );
    let writer = Writer {
        write_pool: WritePool::open_commit(connect, &pool, &OPTIONS),
        commit_statements: read_pool.statements_for(WritePool::Commit.name()),
        read_pool,
        options: OPTIONS,
        releases: ReleaseLimits::DEFAULT,
        sequencer: Sequencer::new(
            WritePool::Sequencer.open(connect, &pool, &OPTIONS),
            &OPTIONS.write,
        ),
        authorizer: Arc::new(GrantAuthorizer),
    };
    (store, writer, ds)
}

pub(crate) fn request(txn: &str, mutations: &str) -> CommitRequest {
    let Value::Array(items) = mutations.parse().unwrap() else {
        panic!("mutations must be an array")
    };
    CommitRequest {
        txn: txn.parse().unwrap(),
        author: Author::new("u1"),
        body: CommitBody::Mutations(MutationBatch::decode(items).unwrap()),
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: liberty_core::api_version!(2025, 2, 19),
        selection_memory: liberty_core::EvaluationMemory::DEFAULT,
        write_grants: WriteGrants::allow_all(),
        selection_access: ReadAccess::All,
    }
}
