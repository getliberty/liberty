//! Finding 2 end-to-end test: on a `drafts`-policy project, a Viewer calling
//! `document_discard` receives `forbidden` identically whether the target draft
//! exists (other-author) or is missing, never leaking existence or authorship
//! via a `Content MCP policy` refusal.

use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::policy_support::{
    assert_forbidden, call_applied, call_tool, draft_create_args, session_with_elicitation,
    set_policy,
};
use super::{create, finish, prepare, url_of};

#[sqlx::test(migrations = false)]
async fn viewer_document_discard_at_drafts_policy_answers_forbidden_uniformly(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &["p1"]);
    let editor_token = create(&db, "p1", "editor", "mcp editor");
    let viewer_token = create(&db, "p1", "viewer", "mcp viewer");
    set_policy(&db, "p1", "drafts");

    let (editor_child, mut editor_pipe) = session_with_elicitation(&db, &editor_token, "p1").await;
    call_applied(
        &mut editor_pipe,
        10,
        "document_create",
        draft_create_args("p1", "existing", "hello"),
    )
    .await;
    finish(editor_child, editor_pipe, &editor_token).await;

    let (viewer_child, mut viewer_pipe) = session_with_elicitation(&db, &viewer_token, "p1").await;
    for (req_id, draft_id) in [(20, "drafts.existing"), (21, "drafts.missing")] {
        let reply = call_tool(
            &mut viewer_pipe,
            req_id,
            "document_discard",
            json!({"project": "p1", "dataset": "d1", "draftId": draft_id}),
        )
        .await;
        assert_forbidden(&reply, &format!("viewer discard {draft_id} at drafts"));
        let text = reply["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(
            !text.contains("Content MCP policy"),
            "viewer discard {draft_id} leaked policy escalation instead of Forbidden: {reply}"
        );
    }
    finish(viewer_child, viewer_pipe, &viewer_token).await;
}
