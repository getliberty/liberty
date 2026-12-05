//! Unit tests for Comments v2 create, update cascade, reply, and reaction planners.

use liberty_value::Value;

use super::super::*;

fn json(s: &str) -> Value {
    s.parse().unwrap()
}

fn sample_message(text: &str) -> Vec<Value> {
    vec![json(&format!(
        r#"{{"_type":"block","_key":"m1","children":[{{"_type":"span","_key":"s1","text":{text:?}}}]}}"#
    ))]
}

fn sample_stored_comment(id: &str, rev: &str, parent: Option<&str>) -> StoredComment {
    let parent_field = parent.map_or_default(|p| format!(r#","parentCommentId":{p:?}"#));
    let doc = json(&format!(
        r#"{{
            "_id":{id:?},
            "_type":"sanity.comment",
            "_rev":{rev:?},
            "_system":{{"createdBy":"user-1"}},
            "threadId":"thread-1"{parent_field},
            "status":"open",
            "reactions":[],
            "target":{{
                "document":{{"_ref":"dataset:proj1.prod:doc-1","_type":"globalDocumentReference","_weak":true}},
                "documentType":"article",
                "sourceDocumentId":"drafts.doc-1",
                "path":{{"field":"body"}}
            }}
        }}"#
    ));
    StoredComment::from_value(id.to_owned(), rev.to_owned(), &doc).unwrap()
}

#[test]
fn create_normalizes_draft_and_version_gdr_and_enforces_reply_rules() {
    let input = CommentCreateInput {
        id: Some("comment-1".parse().unwrap()),
        message: sample_message("Hi"),
        context: None,
        target: Some(CommentTargetCreateInput {
            document_id: "versions.r1.doc-1".into(),
            document_type: "article".into(),
            document_revision_id: Some("rev-1".into()),
            path: Some("body".into()),
            anchor: None,
        }),
        thread_id: Some("thread-1".into()),
        parent_comment_id: None,
    };
    let ops = plan_create(
        input,
        "user-1",
        "dataset:proj1.prod:",
        "gen-id",
        "gen-thread",
        None,
        None,
    )
    .unwrap();
    let created = ops.get(0).unwrap().get("create").unwrap();
    assert_eq!(
        created
            .get("target")
            .unwrap()
            .get("document")
            .unwrap()
            .get("_ref")
            .and_then(Value::as_str),
        Some("dataset:proj1.prod:doc-1")
    );
    assert_eq!(
        created
            .get("target")
            .unwrap()
            .get("sourceDocumentId")
            .and_then(Value::as_str),
        Some("versions.r1.doc-1")
    );

    // Reply inherits target, status, and threadId from parent.
    let parent = sample_stored_comment("comment-1", "rev-1", None);
    let reply_ops = plan_create(
        CommentCreateInput {
            id: Some("reply-1".parse().unwrap()),
            message: sample_message("Reply"),
            context: None,
            target: None,
            thread_id: None,
            parent_comment_id: Some("comment-1".into()),
        },
        "user-2",
        "dataset:proj1.prod:",
        "gen-id",
        "gen-thread",
        Some(&parent),
        None,
    )
    .unwrap();
    let reply_doc = reply_ops.get(0).unwrap().get("create").unwrap();
    assert_eq!(
        reply_doc.get("threadId").and_then(Value::as_str),
        Some("thread-1")
    );
    assert_eq!(
        reply_doc.get("status").and_then(Value::as_str),
        Some("open")
    );

    // Reply to a reply is rejected.
    let reply_parent = sample_stored_comment("reply-1", "rev-2", Some("comment-1"));
    let err = plan_create(
        CommentCreateInput {
            id: None,
            message: sample_message("Nested"),
            context: None,
            target: None,
            thread_id: None,
            parent_comment_id: Some("reply-1".into()),
        },
        "user-3",
        "dataset:proj1.prod:",
        "gen-id",
        "gen-thread",
        Some(&reply_parent),
        None,
    )
    .unwrap_err();
    assert_eq!(err, CommentError::ReplyToReply);
}

#[test]
fn update_cascades_status_and_clear_anchor_atomically() {
    let parent = sample_stored_comment("comment-1", "rev-1", None);
    let reply = sample_stored_comment("reply-1", "rev-2", Some("comment-1"));
    let ops = plan_update(
        &parent,
        &[reply],
        CommentUpdateInput {
            message: Some(sample_message("Edited")),
            status: Some(CommentStatus::Resolved),
            anchor: AnchorUpdate::Clear,
        },
        "2026-12-11T00:00:00Z",
        None,
    )
    .unwrap();
    assert_eq!(ops.len(), 2);
    let p0 = ops.get(0).unwrap().get("patch").unwrap();
    assert_eq!(p0.get("id").and_then(Value::as_str), Some("comment-1"));
    assert_eq!(
        p0.get("set")
            .unwrap()
            .get("lastEditedAt")
            .and_then(Value::as_str),
        Some("2026-12-11T00:00:00Z")
    );
    let p1 = ops.get(1).unwrap().get("patch").unwrap();
    assert_eq!(p1.get("id").and_then(Value::as_str), Some("reply-1"));
    assert!(p1.get("set").unwrap().get("lastEditedAt").is_none());
    assert_eq!(
        p1.get("set").unwrap().get("status").and_then(Value::as_str),
        Some("resolved")
    );
    assert_eq!(p1.get("unset").and_then(Value::as_array).unwrap().len(), 2);
}

#[test]
fn update_on_reply_allows_message_but_rejects_status_and_anchor() {
    let reply = sample_stored_comment("reply-1", "rev-2", Some("comment-1"));

    // Editing message on a reply succeeds.
    let ops = plan_update(
        &reply,
        &[],
        CommentUpdateInput {
            message: Some(sample_message("Edited reply")),
            status: None,
            anchor: AnchorUpdate::Keep,
        },
        "2026-12-11T00:00:00Z",
        None,
    )
    .unwrap();
    assert_eq!(ops.len(), 1);
    let patch = ops.get(0).unwrap().get("patch").unwrap();
    assert_eq!(patch.get("id").and_then(Value::as_str), Some("reply-1"));

    // Mutating status on a reply is rejected (prevents split-brain threads).
    let status_err = plan_update(
        &reply,
        &[],
        CommentUpdateInput {
            message: None,
            status: Some(CommentStatus::Resolved),
            anchor: AnchorUpdate::Keep,
        },
        "2026-12-11T00:00:00Z",
        None,
    )
    .unwrap_err();
    assert!(matches!(status_err, CommentError::InvalidInput(_)));

    // Mutating or clearing anchor on a reply is rejected.
    let clear_err = plan_update(
        &reply,
        &[],
        CommentUpdateInput {
            message: None,
            status: None,
            anchor: AnchorUpdate::Clear,
        },
        "2026-12-11T00:00:00Z",
        None,
    )
    .unwrap_err();
    assert!(matches!(clear_err, CommentError::InvalidInput(_)));
}

#[test]
fn reactions_replace_same_user_short_name_and_preserve_others() {
    let mut comment = sample_stored_comment("comment-1", "rev-1", None);
    comment.reactions = vec![
        json(
            r#"{"_key":"user-1-:heart:","shortName":":heart:","userId":"user-1","addedAt":"2026-01-01T00:00:00Z"}"#,
        ),
        json(
            r#"{"_key":"user-2-:heart:","shortName":":heart:","userId":"user-2","addedAt":"2026-01-01T00:00:00Z"}"#,
        ),
    ];
    let add = plan_add_reaction(
        &comment,
        "user-1",
        ReactionShortName::Heart,
        "2026-12-11T00:00:00Z",
    );
    let next = add
        .get(0)
        .unwrap()
        .get("patch")
        .unwrap()
        .get("set")
        .unwrap()
        .get("reactions")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(next.len(), 2);
    assert_eq!(
        next.get(1).unwrap().get("addedAt").and_then(Value::as_str),
        Some("2026-12-11T00:00:00Z")
    );

    let removed = plan_remove_reaction(&comment, "user-1", ReactionShortName::Heart);
    let after = removed
        .get(0)
        .unwrap()
        .get("patch")
        .unwrap()
        .get("set")
        .unwrap()
        .get("reactions")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(
        after.get(0).unwrap().get("userId").and_then(Value::as_str),
        Some("user-2")
    );
}
