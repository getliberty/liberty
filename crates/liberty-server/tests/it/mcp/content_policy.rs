//! End-to-end stdio Content MCP policy matrix (`read`, `drafts`, `publish`),
//! own-draft vs other-author discard, inline session elicitation for
//! destructive tools, ceiling-never-a-grant, and admin isolation.
//! Human review: auth, policy ceiling, destructive confirmation.

use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::policy_support::{
    ADMIN_TOOLS, assert_applied, assert_forbidden, call_applied, call_elicited, call_tool,
    draft_create_args, session_with_elicitation, set_policy,
};
use super::{create, finish, prepare, url_of};

#[sqlx::test(migrations = false)]
async fn stdio_content_mcp_enforces_levels_own_draft_discard_elicitation_and_role_grants(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &["p1"]);
    let editor_token = create(&db, "p1", "editor", "mcp editor");
    let other_editor = create(&db, "p1", "editor", "other editor");
    let viewer_token = create(&db, "p1", "viewer", "mcp viewer");

    let (editor_child, mut pipe) = session_with_elicitation(&db, &editor_token, "p1").await;

    // Admin commands stay hidden at every policy level (`read`, `drafts`, `publish`).
    for policy in ["read", "drafts", "publish"] {
        set_policy(&db, "p1", policy);
        for admin_tool in ADMIN_TOOLS {
            let reply = call_tool(&mut pipe, 10, admin_tool, json!({"project": "p1"})).await;
            assert!(
                reply["error"].is_object(),
                "{admin_tool} at {policy}: {reply}"
            );
        }
    }

    // Level `read`: reads succeed, all content writes refused.
    set_policy(&db, "p1", "read");
    let read_ok = call_tool(
        &mut pipe,
        11,
        "groq_query",
        json!({"project": "p1", "dataset": "d1", "query": "1 + 1"}),
    )
    .await;
    assert_eq!(read_ok["result"]["structuredContent"]["result"], json!(2));
    assert_forbidden(
        &call_tool(
            &mut pipe,
            12,
            "document_create",
            draft_create_args("p1", "a1", "no"),
        )
        .await,
        "document_create at read",
    );

    // Level `drafts`: create/patch/replace drafts, releases, versions, own-draft discard succeed.
    set_policy(&db, "p1", "drafts");
    call_applied(
        &mut pipe,
        20,
        "document_create",
        draft_create_args("p1", "a1", "v1"),
    )
    .await;
    call_applied(
        &mut pipe,
        21,
        "document_patch",
        json!({"project": "p1", "dataset": "d1", "publishedId": "a1", "draftId": "drafts.a1", "patch": {"set": {"title": "v2"}}}),
    )
    .await;
    call_applied(
        &mut pipe,
        22,
        "document_replace",
        json!({"project": "p1", "dataset": "d1", "document": {"_id": "drafts.a1", "_type": "post", "title": "v3"}}),
    )
    .await;
    call_applied(
        &mut pipe,
        23,
        "release_create",
        json!({"project": "p1", "dataset": "d1", "releaseId": "rel1", "metadata": {"title": "Launch", "releaseType": "undecided"}}),
    )
    .await;
    call_applied(
        &mut pipe,
        24,
        "release_edit",
        json!({"project": "p1", "dataset": "d1", "releaseId": "rel1", "patch": {"set": {"metadata.title": "Launch v2"}}}),
    )
    .await;
    call_applied(
        &mut pipe,
        25,
        "version_create",
        json!({"project": "p1", "dataset": "d1", "publishedId": "a1", "document": {"_id": "versions.rel1.a1", "_type": "post", "title": "v"}}),
    )
    .await;

    // Own draft discard succeeds at `drafts` WITHOUT elicitation.
    call_applied(
        &mut pipe,
        26,
        "document_create",
        draft_create_args("p1", "own1", "mine"),
    )
    .await;
    call_applied(
        &mut pipe,
        27,
        "document_discard",
        json!({"project": "p1", "dataset": "d1", "draftId": "drafts.own1"}),
    )
    .await;

    // Another author edits `drafts.a1` & creates `drafts.other1` -> discarding either is REFUSED at `drafts`.
    let (other_child, mut other_pipe) = session_with_elicitation(&db, &other_editor, "p1").await;
    call_applied(
        &mut other_pipe,
        28,
        "document_patch",
        json!({"project": "p1", "dataset": "d1", "publishedId": "a1", "draftId": "drafts.a1", "patch": {"set": {"title": "other"}}}),
    )
    .await;
    call_applied(
        &mut other_pipe,
        29,
        "document_create",
        draft_create_args("p1", "other1", "theirs"),
    )
    .await;
    finish(other_child, other_pipe, &other_editor).await;

    assert_forbidden(
        &call_tool(
            &mut pipe,
            30,
            "document_discard",
            json!({"project": "p1", "dataset": "d1", "draftId": "drafts.a1"}),
        )
        .await,
        "discard shared draft at drafts",
    );

    // Publish-level tools are REFUSED at `drafts`.
    for (req_id, tool_name, args) in [
        (
            31,
            "document_publish",
            json!({"project": "p1", "dataset": "d1", "publishedId": "a1", "draftId": "drafts.a1"}),
        ),
        (
            32,
            "document_delete",
            json!({"project": "p1", "dataset": "d1", "publishedId": "a1"}),
        ),
        (
            33,
            "release_publish",
            json!({"project": "p1", "dataset": "d1", "releaseId": "rel1"}),
        ),
        (
            34,
            "release_schedule",
            json!({"project": "p1", "dataset": "d1", "releaseId": "rel1", "publishAt": "2030-01-01T00:00:00Z"}),
        ),
    ] {
        assert_forbidden(
            &call_tool(&mut pipe, req_id, tool_name, args).await,
            tool_name,
        );
    }

    // Level `publish`: ceiling-never-a-grant (viewer still blocked) + publish + elicited destructives.
    set_policy(&db, "p1", "publish");
    let (viewer_child, mut viewer_pipe) = session_with_elicitation(&db, &viewer_token, "p1").await;
    assert_forbidden(
        &call_tool(
            &mut viewer_pipe,
            40,
            "document_create",
            draft_create_args("p1", "v1", "no"),
        )
        .await,
        "viewer on publish project",
    );
    finish(viewer_child, viewer_pipe, &viewer_token).await;

    // Discarding another author's draft at `publish` requires typed-id elicitation (`drafts.other1`).
    assert_applied(
        &call_elicited(
            &mut pipe,
            41,
            "document_discard",
            json!({"project": "p1", "dataset": "d1", "draftId": "drafts.other1"}),
            "drafts.other1",
        )
        .await,
        "discard other author's draft at publish",
    );

    let pub_args =
        json!({"project": "p1", "dataset": "d1", "publishedId": "a1", "draftId": "drafts.a1"});
    call_applied(&mut pipe, 42, "document_publish", pub_args.clone()).await;

    // Destructive `document_unpublish`: wrong typed id refused, exact id succeeds.
    let mismatch = call_elicited(
        &mut pipe,
        43,
        "document_unpublish",
        pub_args.clone(),
        "wrong-id",
    )
    .await;
    assert_eq!(mismatch["result"]["isError"], true, "{mismatch}");
    assert!(
        mismatch["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("confirmation_mismatch:"),
        "{mismatch}"
    );
    assert_applied(
        &call_elicited(&mut pipe, 44, "document_unpublish", pub_args.clone(), "a1").await,
        "document_unpublish confirmed",
    );

    // Re-publish, then delete with typed-id confirmation.
    call_applied(&mut pipe, 45, "document_publish", pub_args).await;
    assert_applied(
        &call_elicited(
            &mut pipe,
            46,
            "document_delete",
            json!({"project": "p1", "dataset": "d1", "publishedId": "a1", "includeDrafts": ["versions.rel1.a1"]}),
            "a1",
        )
        .await,
        "document_delete confirmed",
    );

    // Release schedule -> unschedule -> archive -> unarchive -> archive -> delete (with typed-id confirmation).
    call_applied(
        &mut pipe,
        47,
        "release_schedule",
        json!({"project": "p1", "dataset": "d1", "releaseId": "rel1", "publishAt": "2030-01-01T00:00:00Z"}),
    )
    .await;
    call_applied(
        &mut pipe,
        48,
        "release_unschedule",
        json!({"project": "p1", "dataset": "d1", "releaseId": "rel1"}),
    )
    .await;
    call_applied(
        &mut pipe,
        49,
        "release_archive",
        json!({"project": "p1", "dataset": "d1", "releaseId": "rel1"}),
    )
    .await;
    call_applied(
        &mut pipe,
        50,
        "release_unarchive",
        json!({"project": "p1", "dataset": "d1", "releaseId": "rel1"}),
    )
    .await;
    call_applied(
        &mut pipe,
        51,
        "release_archive",
        json!({"project": "p1", "dataset": "d1", "releaseId": "rel1"}),
    )
    .await;
    assert_applied(
        &call_elicited(
            &mut pipe,
            52,
            "release_delete",
            json!({"project": "p1", "dataset": "d1", "releaseId": "rel1"}),
            "rel1",
        )
        .await,
        "release_delete confirmed",
    );

    finish(editor_child, pipe, &editor_token).await;
}
