//! Comments v2 CRUD, reply inheritance, reply patch invariants, atomic status
//! and anchor cascades, reactions, and cascading deletes.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{CollabEnv, P1_HOST, QS_P1, msg};

#[sqlx::test]
async fn crud_replies_cascades_reactions_and_delete(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let admin = env
        .create_session("alice", &[("p1", "administrator")])
        .await;
    let viewer = env.create_session("bob", &[("p1", "viewer")]).await;

    // 1. Create parent comment with explicit inline anchor.
    let (st, created) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}&transactionId=txn-c1"),
            Some(&admin),
            &json!({
                "_id": "comment-1",
                "threadId": "thread-1",
                "message": msg("Parent comment"),
                "target": {
                    "documentId": "drafts.doc-1",
                    "documentType": "article",
                    "path": "body",
                    "anchor": {
                        "type": "portable-text",
                        "start": {"_key": "bk", "offset": 0},
                        "end": {"_key": "bk", "offset": 5},
                        "fieldValue": [{
                            "_type": "block",
                            "_key": "bk",
                            "children": [{"_type": "span", "_key": "sp", "text": "Hello World!"}]
                        }]
                    }
                }
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "create failed: {created}");
    assert_eq!(created["transactionId"], json!("txn-c1"));

    // 2. Reply inherits target, status, threadId; reply-to-reply -> 400; missing parent -> 404.
    let (st, reply) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&viewer),
            &json!({
                "_id": "reply-1",
                "parentCommentId": "comment-1",
                "message": msg("Looks good")
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "reply failed: {reply}");
    let reply_doc = &reply["results"][0]["document"];
    assert_eq!(reply_doc["threadId"], json!("thread-1"));
    assert_eq!(reply_doc["parentCommentId"], json!("comment-1"));
    assert_eq!(
        reply_doc["target"]["document"]["_ref"],
        json!("dataset:p1.d1:doc-1")
    );

    let (st, bad_nested) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&admin),
            &json!({"parentCommentId": "reply-1", "message": msg("Nested")}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_nested}");
    assert_eq!(bad_nested["statusCode"], json!(400));

    let (st, missing_parent) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&admin),
            &json!({"parentCommentId": "does-not-exist", "message": msg("Orphan")}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{missing_parent}");
    assert_eq!(
        missing_parent["message"],
        json!("Comment does-not-exist not found")
    );

    // 3. PATCH on a reply allows message edits, rejects status and anchor updates (400).
    let (st, edited_rep) = env
        .req(
            "PATCH",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/reply-1?{QS_P1}"),
            Some(&admin),
            &json!({"message": msg("Edited reply")}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{edited_rep}");

    let (st, bad_rep_status) = env
        .req(
            "PATCH",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/reply-1?{QS_P1}"),
            Some(&admin),
            &json!({"status": "resolved"}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_rep_status}");

    let (st, bad_rep_anchor) = env
        .req(
            "PATCH",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/reply-1?{QS_P1}"),
            Some(&admin),
            &json!({"anchor": null}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_rep_anchor}");

    // 4. PATCH message + status cascade + anchor clear in one atomic transaction.
    let (st, patched) = env
        .req(
            "PATCH",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/comment-1?{QS_P1}"),
            Some(&admin),
            &json!({
                "message": msg("Edited message"),
                "status": "resolved",
                "anchor": null
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "patch failed: {patched}");
    let results = patched["results"].as_array().unwrap();
    assert_eq!(
        results.len(),
        2,
        "must cascade to parent + reply: {patched}"
    );
    assert_eq!(results[0]["document"]["status"], json!("resolved"));
    // Server-set times are JavaScript `toISOString` text (Studio's own).
    let js_iso = |v: &Value| {
        let Some(t) = v.as_str() else { return false };
        t.len() == 24 && t.ends_with('Z') && t.as_bytes()[19] == b'.'
    };
    assert!(js_iso(&results[0]["document"]["lastEditedAt"]), "{patched}");
    assert!(
        results[0]["document"]["target"]["path"]
            .get("selection")
            .is_none()
    );
    assert!(results[0]["document"].get("contentSnapshot").is_none());
    assert_eq!(results[1]["id"], json!("reply-1"));
    assert_eq!(results[1]["document"]["status"], json!("resolved"));

    // 5. Reactions: add, idempotent replace, second user, remove, invalid shortName.
    let react_path = format!("/v2026-07-18/collaboration/comments/comment-1/reactions?{QS_P1}");
    let (st, r1) = env
        .req(
            "POST",
            P1_HOST,
            &react_path,
            Some(&admin),
            &json!({"shortName": ":heart:"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r1}");
    let reactions = r1["results"][0]["document"]["reactions"]
        .as_array()
        .unwrap();
    assert_eq!(reactions.len(), 1);
    assert!(js_iso(&reactions[0]["addedAt"]), "{r1}");

    let (st, r1_dup) = env
        .req(
            "POST",
            P1_HOST,
            &react_path,
            Some(&admin),
            &json!({"shortName": ":heart:"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r1_dup}");
    assert_eq!(
        r1_dup["results"][0]["document"]["reactions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let (st, r2) = env
        .req(
            "POST",
            P1_HOST,
            &react_path,
            Some(&viewer),
            &json!({"shortName": ":heart:"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r2}");
    assert_eq!(
        r2["results"][0]["document"]["reactions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let (st, r_del) = env
        .req(
            "DELETE",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/comment-1/reactions/%3Aheart%3A?{QS_P1}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r_del}");
    let remaining_reactions = r_del["results"][0]["document"]["reactions"]
        .as_array()
        .unwrap();
    assert_eq!(remaining_reactions.len(), 1);
    assert_eq!(remaining_reactions[0]["userId"], json!("bob"));

    let (st, bad_emoji) = env
        .req(
            "POST",
            P1_HOST,
            &react_path,
            Some(&admin),
            &json!({"shortName": ":party:"}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_emoji}");

    // Percent-encoded slash id not found -> 404 Boom.
    let (st, missing_patch) = env
        .req(
            "PATCH",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/comment%2F1?{QS_P1}"),
            Some(&admin),
            &json!({"status": "open"}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{missing_patch}");
    assert_eq!(
        missing_patch["message"],
        json!("Comment comment/1 not found")
    );

    // 6. DELETE top-level cascades to replies; DELETE missing returns 200 with empty results.
    let del_path = format!("/v2026-07-18/collaboration/comments/comment-1?{QS_P1}");
    let (st, deleted) = env
        .req("DELETE", P1_HOST, &del_path, Some(&admin), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["results"].as_array().unwrap().len(), 2);

    let (st, deleted_again) = env
        .req("DELETE", P1_HOST, &del_path, Some(&admin), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{deleted_again}");
    assert_eq!(deleted_again["results"], json!([]));
}
