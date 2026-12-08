//! What an action request writes and logs, its typed refusals, and
//! publish and unpublish racing edits of the same family; the action
//! builders the other action tests share.

use std::sync::Arc;

use liberty_core::DocumentId;
use liberty_mutate::{Action, ActionErrorKind, DeleteHistory, VersionAction, decode_patch_ops};
use liberty_store::CommitError;
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::commit::fixture::Lake;

pub(crate) fn id(text: &str) -> DocumentId {
    text.parse().unwrap()
}

pub(crate) fn edit(published: &str, ops: &str) -> Action {
    let ops: Value = ops.parse().unwrap();
    Action::Edit {
        target: id(&format!("drafts.{published}")),
        published: id(published),
        patch: decode_patch_ops(&ops).unwrap(),
    }
}

pub(crate) fn publish(published: &str, if_draft: Option<&str>) -> Action {
    Action::Publish {
        source: id(&format!("drafts.{published}")),
        published: id(published),
        if_source_revision: if_draft.map(|rev| rev.parse().unwrap()),
        if_published_revision: None,
    }
}

pub(crate) fn unpublish(published: &str) -> Action {
    Action::Unpublish {
        draft: id(&format!("drafts.{published}")),
        published: id(published),
    }
}

/// The number field `n` of `id`'s stored body, if it exists.
async fn n(lake: &Lake, id: &str) -> Option<f64> {
    let body: Value = lake.body(id).await?.parse().unwrap();
    body.get("n").and_then(Value::as_f64)
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn publish_replaces_published_and_deletes_draft_in_one_logged_transaction(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit("t1", r#"[{"create":{"_id":"drafts.a","_type":"t","n":1}}]"#)
        .await
        .unwrap();
    lake.act("t2", vec![publish("a", Some("t1"))])
        .await
        .unwrap();
    let body = lake.body("a").await.unwrap();
    assert!(
        body.contains(r#""_rev":"t2""#) && body.contains(r#""n":1"#),
        "{body}"
    );
    assert_eq!(lake.body("drafts.a").await, None);
    assert_eq!(lake.rows("txn_log", "t2").await, 1);
    let logged = lake.logged_mutations("t2").await;
    assert!(
        logged.starts_with(r#"[{"createOrReplace":{"_id":"a","_type":"t","n":1"#)
            && logged.ends_with(r#"{"delete":{"id":"drafts.a"}}]"#),
        "{logged}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn refused_actions_carry_their_index_and_write_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"a","_type":"t"}},{"create":{"_id":"drafts.a","_type":"t"}}]"#,
    )
    .await
    .unwrap();
    let stale = lake
        .act(
            "t2",
            vec![edit("a", r#"{"set":{"n":1}}"#), publish("a", Some("nope"))],
        )
        .await;
    assert!(
        matches!(&stale, Err(CommitError::Action { index: 1, kind })
            if matches!(**kind, ActionErrorKind::RevisionMismatch { .. })),
        "{stale:?}"
    );
    let missing = lake.act("t3", vec![publish("b", None)]).await;
    assert!(
        matches!(&missing, Err(CommitError::Action { index: 0, kind })
            if matches!(**kind, ActionErrorKind::NotFound { .. })),
        "{missing:?}"
    );
    let unlisted = lake
        .act(
            "t4",
            vec![Action::Delete {
                published: id("a"),
                include_drafts: Vec::new(),
                history: DeleteHistory::Keep,
            }],
        )
        .await;
    assert!(
        matches!(&unlisted, Err(CommitError::Action { index: 0, kind })
            if matches!(**kind, ActionErrorKind::UnlistedDraft { .. })),
        "{unlisted:?}"
    );
    for txn in ["t2", "t3", "t4"] {
        assert_eq!(lake.rows("txn_log", txn).await, 0, "{txn}");
    }
    let draft = lake.body("drafts.a").await.unwrap();
    assert!(draft.contains(r#""_rev":"t1""#), "{draft}");
}

/// `/data/mutate` stores a client-written `_system` as sent, so a
/// `version.unpublish` of such a version is the client's refusal, never a
/// corrupt store (a 500).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_client_written_system_field_refuses_version_unpublish(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"a","_type":"t"}},
            {"create":{"_id":"versions.r1.a","_type":"t","_system":"x"}}]"#,
    )
    .await
    .unwrap();
    let unpublish = Action::Version(VersionAction::Unpublish {
        version: id("versions.r1.a"),
        published: id("a"),
    });
    let result = lake.act("t2", vec![unpublish]).await;
    assert!(
        matches!(&result, Err(CommitError::Action { index: 0, kind })
            if matches!(**kind, ActionErrorKind::SystemNotAnObject { .. })),
        "{result:?}"
    );
}

/// Runs `actions(i)` as transaction `a<i>` for each `i` at once and
/// returns how many were acknowledged; a refusal must be the conflict the
/// client retries.
async fn race(lake: &Arc<Lake>, n: usize, actions: impl Fn(usize) -> Vec<Action>) -> usize {
    let tasks: Vec<_> = (0..n)
        .map(|i| {
            let (lake, actions) = (Arc::clone(lake), actions(i));
            tokio::spawn(async move { lake.act(&format!("a{i}"), actions).await.map(drop) })
        })
        .collect();
    let mut acked = 0;
    for task in tasks {
        match task.await.unwrap() {
            Ok(()) => acked += 1,
            Err(CommitError::Conflict) => {}
            Err(other) => panic!("a racing action failed: {other:?}"),
        }
    }
    acked
}

/// Edits race one publish: every acknowledged edit is in the family
/// afterwards (an edit after the publish copies the published document
/// into a new draft), and the publish is whole or absent.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn publish_racing_edits_loses_no_update_and_never_half_publishes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Arc::new(Lake::new(pool, &connect).await);
    lake.commit("t0", r#"[{"create":{"_id":"drafts.a","_type":"t","n":0}}]"#)
        .await
        .unwrap();
    let acked = race(&lake, 12, |i| {
        if i == 6 {
            vec![publish("a", None)]
        } else {
            vec![edit("a", r#"{"inc":{"n":1}}"#)]
        }
    })
    .await;
    let published = n(&lake, "a").await;
    let draft = n(&lake, "drafts.a").await;
    let edits_acked = acked - usize::from(published.is_some());
    let total = draft.or(published).unwrap();
    assert_eq!(
        total.to_string(),
        edits_acked.to_string(),
        "{published:?} {draft:?}"
    );
    assert!(published.unwrap_or(0.0) <= total);
}

/// Edits race one unpublish: the published document is gone, and the
/// draft holds every acknowledged edit (whoever created it).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn unpublish_racing_edits_loses_no_update(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Arc::new(Lake::new(pool, &connect).await);
    lake.commit("t0", r#"[{"create":{"_id":"a","_type":"t","n":0}}]"#)
        .await
        .unwrap();
    let acked = race(&lake, 12, |i| {
        if i == 6 {
            vec![unpublish("a")]
        } else {
            vec![edit("a", r#"{"inc":{"n":1}}"#)]
        }
    })
    .await;
    assert_eq!(lake.body("a").await, None, "the unpublish was refused");
    let draft = n(&lake, "drafts.a").await.unwrap();
    assert_eq!(draft.to_string(), (acked - 1).to_string());
}
