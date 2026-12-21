//! Content MCP revision checks across preview and write.

use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::policy_support::{
    call_applied, call_tool, draft_create_args, session_with_elicitation, set_policy,
};
use super::{create, finish, prepare, url_of};

#[sqlx::test(migrations = false)]
async fn document_patch_checks_the_draft_revision_in_preview_and_on_write(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &["p1"]);
    let token = create(&db, "p1", "editor", "mcp patch editor");
    set_policy(&db, "p1", "drafts");
    let (child, mut pipe) = session_with_elicitation(&db, &token, "p1").await;
    call_applied(
        &mut pipe,
        2,
        "document_create",
        draft_create_args("p1", "a1", "v1"),
    )
    .await;
    let get = json!({"project": "p1", "dataset": "d1", "id": "drafts.a1"});
    let read = call_tool(&mut pipe, 3, "document_get", get).await;
    let revision = read["result"]["structuredContent"]["result"]["documents"][0]["_rev"]
        .as_str()
        .unwrap();
    let mut args = json!({
        "project": "p1", "dataset": "d1", "publishedId": "a1", "draftId": "drafts.a1",
        "patch": {"ifRevisionID": revision, "set": {"title": "v2"}}, "dry_run": true
    });
    let plan = call_tool(&mut pipe, 4, "document_patch", args.clone()).await;
    assert_eq!(
        plan["result"]["structuredContent"]["outcome"], "would_apply",
        "{plan}"
    );
    args["dry_run"] = json!(false);
    call_applied(&mut pipe, 5, "document_patch", args.clone()).await;
    for (id, dry_run) in [(6, true), (7, false)] {
        args["dry_run"] = json!(dry_run);
        let stale = call_tool(&mut pipe, id, "document_patch", args.clone()).await;
        assert_eq!(stale["result"]["isError"], true, "{stale}");
        assert!(
            stale["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("conflicted"),
            "{stale}"
        );
    }
    finish(child, pipe, &token).await;
}
