//! Concurrency tests proving `Store::commit_collaboration_thread` serializes
//! replies against parent status cascades and parent deletes with zero
//! split-brain or orphaned replies.

use liberty_core::{EvaluationMemory, api_version};
use liberty_mutate::{
    AnchorUpdate, ArrayKeys, COMMENT_TYPE, CommentCreateInput, CommentStatus, CommentUpdateInput,
    StoredComment, plan_create, plan_delete, plan_update,
};
use liberty_store::{
    Author, CommitBody, CommitMode, CommitRequest, DEFAULT_ORGANIZATION, MutationBatch, ReadAccess,
    StoredCommentRow, ThreadCommitError, ThreadCommitOutcome, ThreadPlan, WriteGrants,
};
use liberty_value::{Array, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::store::{scope, store_and_pool};

fn decode_row(row: StoredCommentRow) -> StoredComment {
    let body = Value::from_slice(row.body.as_json().as_bytes()).unwrap();
    StoredComment::from_value(row.id, row.rev, &body).unwrap()
}

fn commit_req(txn: &str, author: &str, ops: Array) -> CommitRequest {
    CommitRequest {
        txn: txn.parse().unwrap(),
        author: Author::new(author),
        body: CommitBody::Mutations(MutationBatch::decode(ops).unwrap()),
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: api_version!(2025, 2, 19),
        selection_memory: EvaluationMemory::DEFAULT,
        write_grants: WriteGrants::allow_all(),
        selection_access: ReadAccess::Nothing,
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn thread_lock_serializes_concurrent_replies_with_parent_status_and_delete(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, _raw) = store_and_pool(pool, &connect).await;
    let handle = store
        .collaboration()
        .ensure(&DEFAULT_ORGANIZATION)
        .await
        .unwrap();
    let ds_scope = scope("p1", "d1");

    // Seed two top-level comments: `t-status` (race reply vs PATCH status) and
    // `t-delete` (race reply vs DELETE parent).
    for id in ["t-status", "t-delete"] {
        let doc = serde_json::json!([{
            "create": {
                "_id": id,
                "_type": COMMENT_TYPE,
                "_system": {"createdBy": "u1"},
                "threadId": format!("thread-{id}"),
                "status": "open",
                "message": [],
                "reactions": [],
                "target": {
                    "document": {"_ref": "dataset:p1.d1:doc-1", "_type": "globalDocumentReference", "_weak": true},
                    "documentType": "article",
                    "sourceDocumentId": "doc-1"
                }
            }
        }]);
        let Value::Array(ops) = Value::from_slice(doc.to_string().as_bytes()).unwrap() else {
            panic!("array");
        };
        let req = commit_req(&format!("seed-{id}"), "u1", ops);
        store
            .commit_collaboration(&handle, &ds_scope, req)
            .await
            .unwrap();
    }

    // 1. Concurrent reply creation + parent PATCH status="resolved" on `t-status`:
    // regardless of order, EVERY surviving reply MUST end up with status="resolved"
    // (zero split-brain!).
    let reply_fut = {
        let store = store.clone();
        let handle = handle.clone();
        let ds_scope = ds_scope.clone();
        async move {
            store
                .commit_collaboration_thread(&handle, &ds_scope, "t-status", false, |snap| {
                    let parent = decode_row(snap.target.expect("parent exists"));
                    let ops = plan_create(
                        CommentCreateInput {
                            id: Some("r-status".parse().unwrap()),
                            message: Vec::new(),
                            context: None,
                            target: None,
                            thread_id: None,
                            parent_comment_id: Some("t-status".into()),
                        },
                        "u2",
                        "dataset:p1.d1:",
                        "gen-1",
                        "gen-t",
                        Some(&parent),
                        None,
                    )
                    .unwrap();
                    ThreadPlan::Commit(commit_req("txn-reply-status", "u2", ops))
                })
                .await
        }
    };
    let resolve_fut = {
        let store = store.clone();
        let handle = handle.clone();
        let ds_scope = ds_scope.clone();
        async move {
            store
                .commit_collaboration_thread(&handle, &ds_scope, "t-status", true, |snap| {
                    let parent = decode_row(snap.target.expect("parent exists"));
                    let replies: Vec<StoredComment> =
                        snap.replies.into_iter().map(decode_row).collect();
                    let ops = plan_update(
                        &parent,
                        &replies,
                        CommentUpdateInput {
                            message: None,
                            status: Some(CommentStatus::Resolved),
                            anchor: AnchorUpdate::Keep,
                        },
                        "2026-12-11T00:00:00Z",
                        None,
                    )
                    .unwrap();
                    ThreadPlan::Commit(commit_req("txn-resolve-status", "u1", ops))
                })
                .await
        }
    };
    let (r_res, p_res): (
        Result<ThreadCommitOutcome, ThreadCommitError<()>>,
        Result<ThreadCommitOutcome, ThreadCommitError<()>>,
    ) = tokio::join!(reply_fut, resolve_fut);
    r_res.unwrap();
    p_res.unwrap();

    let parent_after = store
        .collaboration()
        .get_comment(&handle, "t-status")
        .await
        .unwrap()
        .unwrap();
    let reply_after = store
        .collaboration()
        .get_comment(&handle, "r-status")
        .await
        .unwrap()
        .unwrap();
    let parent_json: serde_json::Value = serde_json::from_str(parent_after.body.as_json()).unwrap();
    let reply_json: serde_json::Value = serde_json::from_str(reply_after.body.as_json()).unwrap();
    assert_eq!(parent_json["status"], "resolved");
    assert_eq!(
        reply_json["status"], "resolved",
        "reply must never be left open after concurrent parent resolve"
    );

    // 2. Concurrent reply creation + parent DELETE on `t-delete`:
    // either reply wins first and DELETE removes BOTH, or DELETE wins first
    // and reply aborts with missing parent — NEVER an orphaned reply!
    let reply_del_fut = {
        let store = store.clone();
        let handle = handle.clone();
        let ds_scope = ds_scope.clone();
        async move {
            store
                .commit_collaboration_thread::<&'static str, _>(
                    &handle,
                    &ds_scope,
                    "t-delete",
                    false,
                    |snap| {
                        let Some(row) = snap.target else {
                            return ThreadPlan::Abort("missing-parent");
                        };
                        let parent = decode_row(row);
                        let ops = plan_create(
                            CommentCreateInput {
                                id: Some("r-delete".parse().unwrap()),
                                message: Vec::new(),
                                context: None,
                                target: None,
                                thread_id: None,
                                parent_comment_id: Some("t-delete".into()),
                            },
                            "u2",
                            "dataset:p1.d1:",
                            "gen-2",
                            "gen-t2",
                            Some(&parent),
                            None,
                        )
                        .unwrap();
                        ThreadPlan::Commit(commit_req("txn-reply-del", "u2", ops))
                    },
                )
                .await
        }
    };
    let delete_fut = {
        let store = store.clone();
        let handle = handle.clone();
        let ds_scope = ds_scope.clone();
        async move {
            store
                .commit_collaboration_thread::<&'static str, _>(
                    &handle,
                    &ds_scope,
                    "t-delete",
                    true,
                    |snap| {
                        let Some(row) = snap.target else {
                            return ThreadPlan::NoOp;
                        };
                        let parent = decode_row(row);
                        let replies: Vec<StoredComment> =
                            snap.replies.into_iter().map(decode_row).collect();
                        let ops = plan_delete(&parent, &replies);
                        ThreadPlan::Commit(commit_req("txn-delete-parent", "u1", ops))
                    },
                )
                .await
        }
    };
    let (rd_res, del_res) = tokio::join!(reply_del_fut, delete_fut);
    del_res.unwrap();
    assert!(matches!(
        rd_res,
        Ok(ThreadCommitOutcome::Committed(_)) | Err(ThreadCommitError::Aborted("missing-parent"))
    ));
    assert!(
        store
            .collaboration()
            .get_comment(&handle, "t-delete")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .collaboration()
            .get_comment(&handle, "r-delete")
            .await
            .unwrap()
            .is_none(),
        "concurrent reply must NEVER be orphaned after parent delete"
    );
}

/// A reply resolves to the same bytes before and under the root lock.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn comment_pre_read_and_locked_lookup_agree(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (store, _raw) = store_and_pool(pool, &connect).await;
    let collab = store.collaboration();
    let handle = collab.ensure(&DEFAULT_ORGANIZATION).await.unwrap();
    let scope = scope("p1", "d1");
    let ops = serde_json::json!([
        {"create": {"_id": "root", "_type": COMMENT_TYPE}},
        {"create": {"_id": "reply", "_type": COMMENT_TYPE, "parentCommentId": "root"}},
        {"create": {"_id": "nested", "_type": COMMENT_TYPE, "parentCommentId": "reply"}},
        {"create": {"_id": "other", "_type": "post", "parentCommentId": "root"}}
    ]);
    let req = crate::commit::fixture::request("seed", &ops.to_string(), CommitMode::Commit);
    store
        .commit_collaboration(&handle, &scope, req)
        .await
        .unwrap();
    let replies = collab.list_replies(&handle, "root", 1).await.unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].id, "reply");

    for id in ["reply", "other", "absent"] {
        let row = collab.get_comment(&handle, id).await.unwrap();
        assert_eq!(row.as_ref(), replies.iter().find(|r| r.id == id));
        let result = store
            .commit_collaboration_thread(&handle, &scope, id, true, move |snapshot| {
                assert_eq!(snapshot.target, row);
                assert!(snapshot.replies.is_empty(), "a reply cannot act as a root");
                ThreadPlan::<()>::NoOp
            })
            .await
            .unwrap();
        assert!(matches!(result, ThreadCommitOutcome::NoOp));
    }
}
