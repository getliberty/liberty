//! Every comment write is a timed commit (`liberty.commit.duration` by
//! `liberty.commit.result`): a top-level create, a reply, a patch, a
//! reaction and a delete, and a create of an existing id as `rejected`.

use http::StatusCode;
use liberty_api::telemetry::AttributeValue;
use liberty_core::telemetry::{AttributeKey, Histogram};
use liberty_testkit::{CapturingRecorder, Instrument};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{CollabEnv, P1_HOST, QS_P1, msg};

fn commit_results(recorder: &CapturingRecorder) -> Vec<AttributeValue> {
    recorder
        .of(Instrument::Histogram(Histogram::CommitDuration))
        .iter()
        .map(|commit| commit.get(AttributeKey::LibertyCommitResult).unwrap())
        .collect()
}

#[sqlx::test]
async fn comment_writes_are_timed_commits(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (env, recorder) = CollabEnv::recorded(pool, &connect).await;
    let admin = env
        .create_session("alice", &[("p1", "administrator")])
        .await;
    let comments = format!("/v2026-07-18/collaboration/comments?{QS_P1}");
    let parent = json!({
        "_id": "comment-1",
        "threadId": "thread-1",
        "message": msg("Parent"),
        "target": {"documentId": "doc-1", "documentType": "article"}
    });
    let writes = [
        ("POST", comments.clone(), parent.clone(), StatusCode::OK),
        (
            "POST",
            comments.clone(),
            json!({"_id": "reply-1", "parentCommentId": "comment-1", "message": msg("Reply")}),
            StatusCode::OK,
        ),
        (
            "PATCH",
            format!("/v2026-07-18/collaboration/comments/reply-1?{QS_P1}"),
            json!({"message": msg("Edited")}),
            StatusCode::OK,
        ),
        (
            "POST",
            format!("/v2026-07-18/collaboration/comments/comment-1/reactions?{QS_P1}"),
            json!({"shortName": ":heart:"}),
            StatusCode::OK,
        ),
        ("POST", comments.clone(), parent, StatusCode::CONFLICT),
    ];
    for (method, path, body, expected) in &writes {
        let (status, answer) = env.req(method, P1_HOST, path, Some(&admin), body).await;
        assert_eq!(status, *expected, "{method} {path}: {answer}");
    }
    let delete = format!("/v2026-07-18/collaboration/comments/comment-1?{QS_P1}");
    let (status, answer) = env
        .req("DELETE", P1_HOST, &delete, Some(&admin), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let committed = AttributeValue::Static("committed");
    let rejected = AttributeValue::Static("rejected");
    assert_eq!(
        commit_results(&recorder),
        [
            committed, committed, committed, committed, rejected, committed
        ]
    );
}
