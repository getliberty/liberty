//! Findings 1 and 2 tests for Content MCP `document.discard`:
//! - TOCTOU race closed via single-snapshot pinned `_rev`.
//! - Grant-checked dry run before authorship check closes existence/edit oracle.

use liberty_manage::{Error, Mode, content};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{ApplyHook, DiscardReader, seed_rev, setup_member};
use crate::fake::{Lake, mcp};

#[sqlx::test(migrations = false)]
async fn own_draft_discard_refuses_when_concurrent_edit_races_after_authorship_check(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect, &[]).await;
    let (alice, ds_id) = setup_member(&lake, "u-alice", "editor", "drafts").await;
    seed_rev(
        lake.pool(),
        ds_id,
        "drafts.raced",
        1,
        ("rev-alice-1", "", "u-alice", "alice-v1"),
    )
    .await;

    let race_pool = lake.pool().clone();
    let hook: ApplyHook = Box::new(move || {
        Box::pin(async move {
            seed_rev(
                &race_pool,
                ds_id,
                "drafts.raced",
                2,
                ("rev-bob-2", "rev-alice-1", "u-bob", "bob-concurrent-edit"),
            )
            .await;
        })
    });
    let service = lake.service().with_project_reads(
        content::Selection::Local("p1".parse().unwrap()),
        lake.store(),
        DiscardReader::new(lake.pool().clone(), ds_id, false, Some(hook)),
    );
    let result = service
        .run_named(
            &mcp(&alice),
            "document.discard",
            json!({"project": "p1", "dataset": "production", "draftId": "drafts.raced"}),
            Mode::Apply,
            None,
        )
        .await;
    assert!(matches!(result, Err(Error::Invalid(_))), "{result:?}");

    let title: Option<String> = sqlx::query_scalar(
        "SELECT doc->>'title' FROM public.documents WHERE dataset_id = $1 AND id = 'drafts.raced'",
    )
    .bind(ds_id)
    .fetch_optional(lake.pool())
    .await
    .unwrap();
    assert_eq!(title.as_deref(), Some("bob-concurrent-edit"));
}

#[sqlx::test(migrations = false)]
async fn viewer_discard_at_drafts_policy_returns_uniform_forbidden_without_oracle(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect, &[]).await;
    let (viewer, ds_id) = setup_member(&lake, "u-viewer", "viewer", "drafts").await;
    seed_rev(
        lake.pool(),
        ds_id,
        "drafts.own",
        1,
        ("r1", "", "u-viewer", "a"),
    )
    .await;
    seed_rev(
        lake.pool(),
        ds_id,
        "drafts.edited",
        2,
        ("r2", "", "u-viewer", "a"),
    )
    .await;
    seed_rev(
        lake.pool(),
        ds_id,
        "drafts.edited",
        3,
        ("r3", "r2", "u-bob", "b"),
    )
    .await;

    let service = lake.service().with_project_reads(
        content::Selection::Local("p1".parse().unwrap()),
        lake.store(),
        DiscardReader::new(lake.pool().clone(), ds_id, true, None),
    );
    let ctx = mcp(&viewer);
    for draft_id in ["drafts.own", "drafts.edited", "drafts.missing"] {
        let err = service
            .run_named(
                &ctx,
                "document.discard",
                json!({"project": "p1", "dataset": "production", "draftId": draft_id}),
                Mode::Apply,
                None,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Forbidden { .. }),
            "{draft_id}: {err:?}"
        );
    }
}
