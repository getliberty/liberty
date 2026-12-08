//! `Store::commit` end to end: what it writes, what it answers, and the C2
//! rule for transaction ids.

use liberty_mutate::MutationErrorKind;
use liberty_store::{CommitError, CommitMode, CommitOutcome};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{Lake, request, results};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn commit_create_patch_delete_round_trip(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let created = lake
        .commit(
            "t1",
            r#"[{"create":{"_id":"a","_type":"post","title":"one"}}]"#,
        )
        .await
        .unwrap();
    assert_eq!(results(&created), [("a".to_owned(), "create".to_owned())]);
    let body = lake.body("a").await.unwrap();
    assert!(
        body.starts_with(r#"{"_id":"a","_type":"post","title":"one","#),
        "{body}"
    );
    assert!(body.contains(r#""_rev":"t1""#), "{body}");

    let patched = lake
        .commit("t2", r#"[{"patch":{"id":"a","set":{"title":"two"}}}]"#)
        .await
        .unwrap();
    assert_eq!(results(&patched), [("a".to_owned(), "update".to_owned())]);
    let body = lake.body("a").await.unwrap();
    assert!(
        body.contains(r#""title":"two""#) && body.contains(r#""_rev":"t2""#),
        "{body}"
    );

    let deleted = lake
        .commit("t3", r#"[{"delete":{"id":"a"}}]"#)
        .await
        .unwrap();
    assert_eq!(results(&deleted), [("a".to_owned(), "delete".to_owned())]);
    assert_eq!(lake.body("a").await, None);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn commit_delete_by_query_removes_selected_documents_atomically(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"a","_type":"t"}},{"create":{"_id":"drafts.a","_type":"t"}},
            {"create":{"_id":"b","_type":"t"}}]"#,
    )
    .await
    .unwrap();
    let deleted = lake
        .commit(
            "t2",
            r#"[{"delete":{"query":"*[_id in $ids]","params":{"ids":["a","drafts.a","zz"]}}}]"#,
        )
        .await
        .unwrap();
    let mut ids: Vec<_> = results(&deleted).into_iter().map(|(id, _)| id).collect();
    ids.sort();
    assert_eq!(ids, ["a", "drafts.a"]);
    assert_eq!(lake.body("a").await, None);
    assert_eq!(lake.body("drafts.a").await, None);
    assert!(lake.body("b").await.is_some());
}

/// The selection sees the mutations before it in the same transaction.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn query_selection_sees_the_transaction_so_far(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t","n":1}}]"#)
        .await
        .unwrap();
    let outcome = lake
        .commit(
            "t2",
            r#"[{"create":{"_id":"b","_type":"t","n":1}},
                {"patch":{"id":"a","set":{"n":2}}},
                {"delete":{"query":"*[n == 1]"}}]"#,
        )
        .await
        .unwrap();
    assert_eq!(
        results(&outcome),
        [
            ("b".to_owned(), "create".to_owned()),
            ("a".to_owned(), "update".to_owned()),
            ("b".to_owned(), "delete".to_owned()),
        ]
    );
    assert!(lake.body("a").await.is_some());
    assert_eq!(lake.body("b").await, None);
}

/// Studio's teardown: a delete by query that matches nothing commits no
/// row and answers its transaction id (W6a ruling Q5).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn empty_selection_writes_nothing(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let outcome = lake
        .commit(
            "t1",
            r#"[{"delete":{"query":"*[_id in $ids]","params":{"ids":[]}}}]"#,
        )
        .await
        .unwrap();
    assert!(matches!(outcome, CommitOutcome::Committed(_)));
    assert_eq!(outcome.receipt().results().len(), 0);
    assert_eq!(lake.rows("txn_index", "t1").await, 0);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn commit_writes_document_index_log_and_pending_in_one_transaction(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"a","_type":"t"}},{"create":{"_id":"b","_type":"t"}}]"#,
    )
    .await
    .unwrap();
    assert_eq!(lake.rows("txn_index", "t1").await, 1);
    assert_eq!(lake.rows("txn_log", "t1").await, 1);
    let queued = lake.rows("txn_pending", "t1").await + lake.rows("txn_seq", "t1").await;
    assert_eq!(queued, 1, "pending, or already stamped");
    let (ids, prev): (Vec<String>, Vec<String>) = sqlx::query_as(
        "SELECT doc_ids, prev_revs FROM txn_index WHERE dataset_id = $1 AND txn_id = 't1'",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_eq!(
        (ids, prev),
        (
            vec!["a".into(), "b".into()],
            vec![String::new(), String::new()]
        )
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn reused_transaction_id_is_already_exists(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await
        .unwrap();
    let again = lake
        .commit("t1", r#"[{"create":{"_id":"b","_type":"t"}}]"#)
        .await;
    assert!(
        matches!(again, Err(CommitError::TransactionExists)),
        "{again:?}"
    );
    assert_eq!(lake.body("b").await, None);
}

/// C2: a committed transaction sent again answers "exists", even though
/// its `ifRevisionID` no longer matches.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn retry_of_committed_publish_is_already_exists(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await
        .unwrap();
    let edit = r#"[{"patch":{"id":"a","ifRevisionID":"t1","set":{"x":1}}}]"#;
    lake.commit("t2", edit).await.unwrap();
    let retried = lake.commit("t2", edit).await;
    assert!(
        matches!(retried, Err(CommitError::TransactionExists)),
        "{retried:?}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn if_revision_mismatch_is_document_revision_id_does_not_match(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await
        .unwrap();
    let stale = lake
        .commit(
            "t2",
            r#"[{"create":{"_id":"b","_type":"t"}},
                {"patch":{"id":"a","ifRevisionID":"nope","set":{"x":1}}}]"#,
        )
        .await;
    let Err(CommitError::Mutation(error)) = stale else {
        panic!("{stale:?}")
    };
    assert_eq!(error.index, 1);
    assert!(matches!(error.kind, MutationErrorKind::RevisionMismatch(_)));
    assert_eq!(
        lake.body("b").await,
        None,
        "nothing of the transaction is written"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn dry_run_writes_nothing_and_schedules_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let req = request(
        "t1",
        r#"[{"create":{"_id":"a","_type":"t"}}]"#,
        CommitMode::DryRun,
    );
    let outcome = lake.store.commit(&lake.ds, req).await.unwrap();
    assert!(matches!(outcome, CommitOutcome::DryRun(_)));
    assert_eq!(results(&outcome), [("a".to_owned(), "create".to_owned())]);
    assert_eq!(lake.body("a").await, None);
    assert_eq!(lake.rows("txn_index", "t1").await, 0);
    assert_eq!(lake.rows("txn_pending", "t1").await, 0);
}

/// The body is the planned document's `write_json`: key order and number
/// text as sent, never through `jsonb`.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn stored_body_preserves_key_order_and_number_text(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"a","_type":"t","zz":1e21,"aa":0.000001,"m":{"b":1,"a":2}}}]"#,
    )
    .await
    .unwrap();
    let body = lake.body("a").await.unwrap();
    assert!(
        body.starts_with(r#"{"_id":"a","_type":"t","zz":1e+21,"aa":0.000001,"m":{"b":1,"a":2},"#),
        "{body}"
    );
}
