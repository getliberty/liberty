//! Proves `Store::is_draft_exclusively_authored_by` and
//! `Store::document_created_at_micros` across unsequenced (`txn_pending` +
//! `txn_log`) and sequenced (`txn_docs`) revisions, multi-author edits,
//! recreated drafts after another author's delete, imports, published
//! documents, and missing documents.

use std::convert::Infallible;

use liberty_core::{AclMode, DatasetScope, DocumentId, EvaluationMemory, Rev, api_version};
use liberty_mutate::ArrayKeys;
use liberty_store::{
    Author, CommitBody, CommitMode, CommitRequest, DocumentBody, MutationBatch, ReadAccess, Store,
    WriteGrants, new_transaction_id,
};
use liberty_value::{Array, Value};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{MIGRATOR, dataset, store};

async fn commit_mutation(
    s: &Store,
    scope: &DatasetScope,
    author: &str,
    mutation: serde_json::Value,
) -> Rev {
    let ds = s.dataset(scope).await.unwrap();
    let item: Value = serde_json::from_value(mutation).unwrap();
    let batch = MutationBatch::decode(Array::from(vec![item])).unwrap();
    let txn = new_transaction_id();
    let rev = Rev::from(txn.clone());
    s.commit(
        &ds,
        CommitRequest {
            txn,
            author: Author::new(author),
            body: CommitBody::Mutations(batch),
            mode: CommitMode::Commit,
            array_keys: ArrayKeys::AsSent,
            api_version: api_version!(2025, 2, 19),
            selection_memory: EvaluationMemory::DEFAULT,
            write_grants: WriteGrants::allow_all(),
            selection_access: ReadAccess::All,
        },
    )
    .await
    .unwrap();
    rev
}

async fn own_rev(s: &Store, scope: &DatasetScope, id: &str, author: &str) -> Option<Rev> {
    let id: DocumentId = id.parse().unwrap();
    s.is_draft_exclusively_authored_by(scope, &id, author)
        .await
        .unwrap()
}

async fn sequence_all(pool: &sqlx::PgPool, ds_id: i32) {
    sqlx::query("SELECT liberty_write.sequence($1, 100)")
        .bind(ds_id)
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn own_draft_authorship_requires_every_revision_to_match_caller(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = pool_opts
        .clone()
        .connect_with(connect.clone())
        .await
        .unwrap();
    let s = store(pool_opts, &connect);
    let ds = dataset(&s, AclMode::Private).await;
    let scope = ds.scope.clone();

    // Create + edit `drafts.own` exclusively as u-alice.
    commit_mutation(
        &s,
        &scope,
        "u-alice",
        json!({"create": {"_id": "drafts.own", "_type": "post", "title": "v1"}}),
    )
    .await;
    let rev = commit_mutation(
        &s,
        &scope,
        "u-alice",
        json!({"patch": {"id": "drafts.own", "set": {"title": "v2"}}}),
    )
    .await;

    // Works before and after sequencing, returning the live `_rev`.
    assert_eq!(
        own_rev(&s, &scope, "drafts.own", "u-alice").await,
        Some(rev.clone())
    );
    assert_eq!(own_rev(&s, &scope, "drafts.own", "u-bob").await, None);
    let own_id: DocumentId = "drafts.own".parse().unwrap();
    assert!(
        s.document_created_at_micros(&scope, &own_id)
            .await
            .unwrap()
            .is_some()
    );

    sequence_all(&raw, ds.id).await;
    assert_eq!(
        own_rev(&s, &scope, "drafts.own", "u-alice").await,
        Some(rev)
    );
    assert_eq!(own_rev(&s, &scope, "drafts.own", "u-bob").await, None);

    // Release version exclusively authored by u-alice qualifies too.
    let v_rev = commit_mutation(
        &s,
        &scope,
        "u-alice",
        json!({"create": {"_id": "versions.r1.item", "_type": "post", "title": "v1"}}),
    )
    .await;
    assert_eq!(
        own_rev(&s, &scope, "versions.r1.item", "u-alice").await,
        Some(v_rev)
    );
    assert_eq!(own_rev(&s, &scope, "versions.r1.item", "u-bob").await, None);

    // Draft created by u-alice, edited by u-bob: neither qualifies.
    commit_mutation(
        &s,
        &scope,
        "u-alice",
        json!({"create": {"_id": "drafts.shared", "_type": "post", "title": "a"}}),
    )
    .await;
    commit_mutation(
        &s,
        &scope,
        "u-bob",
        json!({"patch": {"id": "drafts.shared", "set": {"title": "b"}}}),
    )
    .await;
    sequence_all(&raw, ds.id).await;
    assert_eq!(own_rev(&s, &scope, "drafts.shared", "u-alice").await, None);
    assert_eq!(own_rev(&s, &scope, "drafts.shared", "u-bob").await, None);

    // Published, imported, and missing documents never qualify.
    commit_mutation(
        &s,
        &scope,
        "u-alice",
        json!({"create": {"_id": "pub1", "_type": "post", "title": "live"}}),
    )
    .await;
    assert_eq!(own_rev(&s, &scope, "pub1", "u-alice").await, None);

    let body = DocumentBody::from_json(
        r#"{"_id":"drafts.imported","_type":"post","title":"seed"}"#.to_owned(),
    )
    .unwrap();
    s.import(&ds, [Ok::<_, Infallible>(body)], "import")
        .await
        .unwrap();
    commit_mutation(
        &s,
        &scope,
        "u-alice",
        json!({"patch": {"id": "drafts.imported", "set": {"title": "edited"}}}),
    )
    .await;
    assert_eq!(
        own_rev(&s, &scope, "drafts.imported", "u-alice").await,
        None
    );

    let missing: DocumentId = "drafts.missing".parse().unwrap();
    assert_eq!(own_rev(&s, &scope, "drafts.missing", "u-alice").await, None);
    assert!(
        s.document_created_at_micros(&scope, &missing)
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn recreated_draft_after_other_authors_delete_qualifies_and_reimport_stays_closed(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = pool_opts
        .clone()
        .connect_with(connect.clone())
        .await
        .unwrap();
    let s = store(pool_opts, &connect);
    let ds = dataset(&s, AclMode::Private).await;
    let scope = ds.scope.clone();

    // Bob creates and deletes `drafts.reborn`, then Alice creates and patches it fresh.
    commit_mutation(
        &s,
        &scope,
        "u-bob",
        json!({"create": {"_id": "drafts.reborn", "_type": "post", "title": "old"}}),
    )
    .await;
    commit_mutation(
        &s,
        &scope,
        "u-bob",
        json!({"delete": {"id": "drafts.reborn"}}),
    )
    .await;
    sequence_all(&raw, ds.id).await;
    commit_mutation(
        &s,
        &scope,
        "u-alice",
        json!({"create": {"_id": "drafts.reborn", "_type": "post", "title": "fresh"}}),
    )
    .await;
    let reborn_rev = commit_mutation(
        &s,
        &scope,
        "u-alice",
        json!({"patch": {"id": "drafts.reborn", "set": {"title": "fresh-2"}}}),
    )
    .await;

    assert_eq!(
        own_rev(&s, &scope, "drafts.reborn", "u-alice").await,
        Some(reborn_rev),
        "current incarnation was created and edited solely by u-alice"
    );
    assert_eq!(own_rev(&s, &scope, "drafts.reborn", "u-bob").await, None);

    // Alice creates and deletes `drafts.reimported`, then an import recreates it
    // without a creation row in `txn_docs`/`txn_pending`, then Alice patches it:
    // must fail closed because the chain does not reach `prev_rev = ''`.
    commit_mutation(
        &s,
        &scope,
        "u-alice",
        json!({"create": {"_id": "drafts.reimported", "_type": "post", "title": "a"}}),
    )
    .await;
    commit_mutation(
        &s,
        &scope,
        "u-alice",
        json!({"delete": {"id": "drafts.reimported"}}),
    )
    .await;
    let body = DocumentBody::from_json(
        r#"{"_id":"drafts.reimported","_type":"post","title":"imported"}"#.to_owned(),
    )
    .unwrap();
    s.import(&ds, [Ok::<_, Infallible>(body)], "import")
        .await
        .unwrap();
    commit_mutation(
        &s,
        &scope,
        "u-alice",
        json!({"patch": {"id": "drafts.reimported", "set": {"title": "patched"}}}),
    )
    .await;
    assert_eq!(
        own_rev(&s, &scope, "drafts.reimported", "u-alice").await,
        None,
        "imported incarnation breaks the creation chain and must fail closed"
    );
}
