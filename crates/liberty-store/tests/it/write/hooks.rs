//! M5-F1 store-level hooks: `CommitBody::Release` (M5-R2) and
//! `CommitBody::Variant` (M5-V2) commit atomically through `Store::commit`.

use liberty_core::{AclMode, EvaluationMemory, api_version};
use liberty_mutate::{ArrayKeys, Conditions, ReleaseAction, VariantAction};
use liberty_store::{
    Author, CommitBody, CommitMode, CommitOutcome, CommitRequest, ReleaseBatch, VariantBatch,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{dataset, store};

fn commit_request(txn: &str, body: CommitBody) -> CommitRequest {
    CommitRequest {
        txn: txn.parse().unwrap(),
        author: Author::new("u1"),
        body,
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: api_version!(2025, 8, 18),
        selection_memory: EvaluationMemory::DEFAULT,
        write_grants: liberty_store::WriteGrants::allow_all(),
        selection_access: liberty_store::ReadAccess::All,
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn release_and_variant_batches_reach_store_placeholders(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;

    let release = ReleaseBatch::new(vec![ReleaseAction::Create {
        release: "r1".parse().unwrap(),
        metadata: None,
    }]);
    let outcome = store
        .commit(&ds, commit_request("t1", CommitBody::Release(release)))
        .await
        .unwrap();
    assert!(
        matches!(outcome, CommitOutcome::Committed(_)),
        "expected CommitOutcome::Committed for release batch, got {outcome:?}"
    );

    let variant = VariantBatch::new(vec![VariantAction::definition_create(
        "v1".parse().unwrap(),
        Conditions::empty(),
        None,
        None,
    )]);
    store
        .commit(&ds, commit_request("t2", CommitBody::Variant(variant)))
        .await
        .expect("variant batch commits through Store::commit (M5-V2)");
}
