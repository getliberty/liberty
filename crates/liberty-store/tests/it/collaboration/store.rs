//! Store integration tests for collaboration store lifecycle, sequencing,
//! notifications, partial-index lookup, GROQ queries, and purge guards.

use std::time::Duration;

use liberty_core::{
    DatasetScope, EvaluationMemory, OrganizationId, Perspective, TransactionId, api_version,
};
use liberty_groq::{DateTime, EvalContext, evaluate, parse};
use liberty_mutate::ArrayKeys;
use liberty_store::{
    Author, CommitBody, CommitMode, CommitRequest, DEFAULT_ORGANIZATION, LogWake, MutationBatch,
    NewProject, ReadAccess, Store, StoreError, WriteGrants,
};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, Row as _};

use crate::fixture;

pub(super) async fn store_and_pool(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
) -> (Store, PgPool) {
    let raw = pool.clone().connect_with(connect.clone()).await.unwrap();
    let store = fixture::store(pool, connect);
    (store, raw)
}

pub(super) fn scope(project: &str, dataset: &str) -> DatasetScope {
    DatasetScope {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn collaboration_store_uses_negative_ids_disjoint_from_datasets(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, raw) = store_and_pool(pool, &connect).await;
    let project = NewProject::in_default_organization("p1".parse().unwrap(), "P1");
    store.catalog().upsert_project(&project).await.unwrap();
    let scope = scope("p1", "d1");
    store
        .catalog()
        .create_dataset(&scope, liberty_core::AclMode::Private, None, "u1")
        .await
        .unwrap();
    let content_ds = store.dataset(&scope).await.unwrap();
    assert!(content_ds.id > 0);

    // Ensure is idempotent and race-safe under concurrent calls.
    let collab = store.collaboration();
    let (h1, h2) = tokio::join!(
        collab.ensure(&DEFAULT_ORGANIZATION),
        collab.ensure(&DEFAULT_ORGANIZATION),
    );
    let h1 = h1.unwrap();
    let h2 = h2.unwrap();
    assert_eq!(h1, h2);
    assert!(h1.id() < 0, "expected negative id, got {}", h1.id());

    // Collaboration store rows never leak into `live_datasets`.
    let leaked: i64 = sqlx::query_scalar("SELECT count(*) FROM live_datasets WHERE dataset_id < 0")
        .fetch_one(&raw)
        .await
        .unwrap();
    assert_eq!(leaked, 0);

    // Unknown organization returns `OrganizationNotFound`.
    let missing: OrganizationId = "no-such-org".parse().unwrap();
    assert!(matches!(
        store.collaboration().ensure(&missing).await,
        Err(StoreError::OrganizationNotFound)
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn collaboration_store_commits_sequences_notifies_and_purges_cleanly(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, raw) = store_and_pool(pool, &connect).await;
    sqlx::query(
        "INSERT INTO organizations (organization_id, name) VALUES ('org-purge', 'Purge Org')",
    )
    .execute(&raw)
    .await
    .unwrap();
    let org: OrganizationId = "org-purge".parse().unwrap();
    let handle = store.collaboration().ensure(&org).await.unwrap();
    assert!(handle.id() < 0);

    let mut wakes = store.log_wakes().await.unwrap();
    let scope = scope("p1", "d1");

    let mutations: Value = r#"[
        {"create": {
            "_id": "c-1",
            "_type": "sanity.comment",
            "_system": {"createdBy": "u1"},
            "threadId": "t-1",
            "status": "open",
            "message": [{"_type": "block", "children": [{"_type": "span", "text": "Hello"}]}],
            "reactions": [],
            "target": {
                "document": {"_ref": "dataset:p1.d1:doc-1", "_type": "globalDocumentReference", "_weak": true},
                "documentType": "article",
                "sourceDocumentId": "doc-1"
            }
        }},
        {"create": {
            "_id": "r-1",
            "_type": "sanity.comment",
            "_system": {"createdBy": "u2"},
            "threadId": "t-1",
            "parentCommentId": "c-1",
            "status": "open",
            "message": [{"_type": "block", "children": [{"_type": "span", "text": "Reply"}]}],
            "reactions": [],
            "target": {
                "document": {"_ref": "dataset:p1.d1:doc-1", "_type": "globalDocumentReference", "_weak": true},
                "documentType": "article",
                "sourceDocumentId": "doc-1"
            }
        }}
    ]"#
    .parse()
    .unwrap();
    let Value::Array(arr) = mutations else {
        panic!("expected array");
    };
    let batch = MutationBatch::decode(arr).unwrap();
    let txn: TransactionId = "txn-collab-1".parse().unwrap();
    let req = CommitRequest {
        txn,
        author: Author::new("u1"),
        body: CommitBody::Mutations(batch),
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: api_version!(2025, 2, 19),
        selection_memory: EvaluationMemory::DEFAULT,
        write_grants: WriteGrants::allow_all(),
        selection_access: ReadAccess::Nothing,
    };
    let outcome = store
        .commit_collaboration(&handle, &scope, req)
        .await
        .unwrap();
    assert_eq!(outcome.receipt().results().len(), 2);

    // Sequencer runs and sends NOTIFY with the negative dataset_id.
    let wake = tokio::time::timeout(Duration::from_secs(3), wakes.next())
        .await
        .expect("expected NOTIFY wake for negative dataset_id")
        .unwrap();
    assert_eq!(wake, LogWake::Dataset(handle.id()));

    // Comment lookup and partial-index reply listing work.
    assert!(
        store
            .collaboration()
            .get_comment(&handle, "c-1")
            .await
            .unwrap()
            .is_some()
    );
    let replies = store
        .collaboration()
        .list_replies(&handle, "c-1", 100)
        .await
        .unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].id, "r-1");

    // Bounded list_replies returns typed TooManyCommentReplies when over limit.
    let overflow = store
        .collaboration()
        .list_replies(&handle, "c-1", 0)
        .await
        .unwrap_err();
    assert!(matches!(
        overflow,
        StoreError::TooManyCommentReplies { ref parent_id, limit: 0 } if parent_id == "c-1"
    ));

    // GROQ query over `open_collaboration_source` returns the comments.
    let source = store
        .open_collaboration_source(
            &handle,
            scope.project.clone(),
            &Perspective::Raw,
            EvaluationMemory::DEFAULT,
            ReadAccess::All,
        )
        .await
        .unwrap();
    let count = tokio::task::spawn_blocking(move || {
        let q = parse(r#"count(*[_type == "sanity.comment"])"#).unwrap();
        evaluate(&q, &source, &EvalContext::new(DateTime::EPOCH)).unwrap()
    })
    .await
    .unwrap();
    assert_eq!(count, liberty_groq::Value::number(2.0));

    // Guard: cannot purge while live (55000), cannot delete store while rows remain (23503).
    assert!(
        store
            .collaboration()
            .purge_rows(&handle, 100)
            .await
            .is_err()
    );
    assert!(store.collaboration().delete_store(&handle).await.is_err());

    // Tombstone -> purge until 0 -> delete organization cascades cleanly.
    store.collaboration().tombstone(&handle).await.unwrap();
    loop {
        let n = store
            .collaboration()
            .purge_rows(&handle, 100)
            .await
            .unwrap();
        if n == 0 {
            break;
        }
    }
    sqlx::query("DELETE FROM organizations WHERE organization_id = 'org-purge'")
        .execute(&raw)
        .await
        .unwrap();
    assert!(store.collaboration().find(&org).await.unwrap().is_none());
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn list_replies_uses_partial_index_documents_collab_parent(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, raw) = store_and_pool(pool, &connect).await;
    let handle = store
        .collaboration()
        .ensure(&DEFAULT_ORGANIZATION)
        .await
        .unwrap();

    // Use the production SQL for both variants of the cached query. A generic
    // plan must prove the partial predicate without knowing parameter values.
    let mut tx = raw.begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    let sql = include_str!("../../../src/collaboration/list_replies.sql");
    let custom: Vec<String> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN (COSTS OFF) {sql}")))
            .bind(handle.id())
            .bind("parent-1")
            .bind(101_i64)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    let generic = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (GENERIC_PLAN, COSTS OFF) {sql}"
    )))
    .fetch_all(&mut *tx)
    .await
    .unwrap()
    .into_iter()
    .map(|row| row.get::<String, _>(0))
    .collect::<Vec<_>>();
    for plan in [custom, generic] {
        let joined = plan.join("\n");
        assert!(
            joined.contains("documents_collab_parent"),
            "expected PG18 to select documents_collab_parent, got:\n{joined}"
        );
    }
}
