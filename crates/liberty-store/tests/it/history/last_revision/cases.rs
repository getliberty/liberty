//! `HistoryPoint::LastRevision` semantics over a real sequenced log.

use liberty_store::{Author, CommitMode, HistoryPoint, ReadAccess};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::commit::fixture::{Lake, request};
use crate::history::support::{ids, lake};

fn summary(body: &Value) -> String {
    let object = body.as_object().unwrap();
    let field = |key| {
        object
            .get(key)
            .map_or("-".to_owned(), Value::to_json_string)
    };
    format!("{} {} {}", field("_id"), field("_rev"), field("n"))
}

async fn last_rev(lake: &Lake, id_list: &[&str], access: ReadAccess) -> Vec<String> {
    let found = lake
        .store
        .documents_at(&lake.ds, access, &ids(id_list), &HistoryPoint::LastRevision)
        .await
        .unwrap();
    found.iter().map(summary).collect()
}

/// A deleted document returns its exact body right before the delete,
/// including across delete -> re-create -> delete cycles.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn last_revision_of_deleted_document(pool: PgPoolOptions, connect: PgConnectOptions) {
    let txns: &[(&str, &str, &str)] = &[
        (
            "t1",
            "u1",
            r#"[{"create":{"_id":"a","_type":"post","n":1}}]"#,
        ),
        ("t2", "u1", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#),
        ("t3", "u1", r#"[{"delete":{"id":"a"}}]"#),
        (
            "t4",
            "u1",
            r#"[{"create":{"_id":"b","_type":"post","n":10}}]"#,
        ),
        ("t5", "u1", r#"[{"delete":{"id":"b"}}]"#),
        (
            "t6",
            "u1",
            r#"[{"create":{"_id":"b","_type":"post","n":20}}]"#,
        ),
        ("t7", "u1", r#"[{"patch":{"id":"b","set":{"n":21}}}]"#),
        ("t8", "u1", r#"[{"delete":{"id":"b"}}]"#),
    ];
    let lake = lake(pool, &connect, txns).await;
    assert_eq!(
        last_rev(&lake, &["a", "b"], ReadAccess::All).await,
        [r#""a" "t2" 2"#, r#""b" "t7" 21"#],
        "each deleted document returns its body right before its latest delete"
    );
}

/// A live document returns its current body; drafts and versions follow
/// request order and access control.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn last_revision_of_live_document_is_current(pool: PgPoolOptions, connect: PgConnectOptions) {
    let txns: &[(&str, &str, &str)] = &[
        (
            "t1",
            "u1",
            r#"[{"create":{"_id":"a","_type":"post","n":1}}]"#,
        ),
        ("t2", "u1", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#),
        (
            "t3",
            "u1",
            r#"[{"create":{"_id":"drafts.a","_type":"post","n":3}}]"#,
        ),
        (
            "t4",
            "u1",
            r#"[{"create":{"_id":"versions.r1.a","_type":"post","n":4}}]"#,
        ),
    ];
    let lake = lake(pool, &connect, txns).await;
    assert_eq!(
        last_rev(
            &lake,
            &["versions.r1.a", "a", "drafts.a", "a"],
            ReadAccess::All
        )
        .await,
        [
            r#""versions.r1.a" "t4" 4"#,
            r#""a" "t2" 2"#,
            r#""drafts.a" "t3" 3"#,
        ],
        "live documents return current bodies in request order, deduplicated"
    );
    assert_eq!(
        last_rev(
            &lake,
            &["a", "drafts.a", "versions.r1.a"],
            ReadAccess::PublicRootIds
        )
        .await,
        [r#""a" "t2" 2"#],
        "anonymous access never exposes drafts or versions"
    );
}

/// Unknown ids that never existed are absent; mixed queries keep only live
/// and deleted ids in request order.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn last_revision_of_unknown_id_is_absent(pool: PgPoolOptions, connect: PgConnectOptions) {
    let txns: &[(&str, &str, &str)] = &[
        (
            "t1",
            "u1",
            r#"[{"create":{"_id":"live","_type":"post","n":1}}]"#,
        ),
        (
            "t2",
            "u1",
            r#"[{"create":{"_id":"gone","_type":"post","n":2}}]"#,
        ),
        ("t3", "u1", r#"[{"delete":{"id":"gone"}}]"#),
    ];
    let lake = lake(pool, &connect, txns).await;
    assert!(
        last_rev(&lake, &["never-existed", "drafts.nope"], ReadAccess::All)
            .await
            .is_empty(),
        "unknown ids must be absent"
    );
    assert_eq!(
        last_rev(
            &lake,
            &["nope", "gone", "live", "also-missing"],
            ReadAccess::All
        )
        .await,
        [r#""gone" "t2" 2"#, r#""live" "t1" 1"#],
        "mixed query returns deleted and live ids in request order, omitting unknowns"
    );
}

/// Unsequenced commits sitting in `txn_pending` (an edit and a delete) must
/// never leak into `HistoryPoint::LastRevision` or make a live document
/// disappear before the sequencer stamps them.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn last_revision_ignores_unsequenced_pending_writes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let txns: &[(&str, &str, &str)] = &[
        (
            "t1",
            "u1",
            r#"[{"create":{"_id":"a","_type":"post","n":1}}]"#,
        ),
        (
            "t2",
            "u1",
            r#"[{"create":{"_id":"b","_type":"post","n":10}}]"#,
        ),
    ];
    let lake = lake(pool, &connect, txns).await;

    // Hold the sequencer lock on a dedicated connection so new commits stay in `txn_pending`.
    let mut blocker = lake.db.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock(liberty_write.seq_lock_class(), $1)")
        .bind(lake.ds.id)
        .execute(&mut *blocker)
        .await
        .unwrap();

    for (txn, muts) in [
        ("t3", r#"[{"patch":{"id":"a","set":{"n":99}}}]"#),
        ("t4", r#"[{"delete":{"id":"b"}}]"#),
    ] {
        let mut commit = request(txn, muts, CommitMode::Commit);
        commit.author = Author::new("u1");
        lake.store.commit(&lake.ds, commit).await.unwrap();
    }

    assert_eq!(
        last_rev(&lake, &["a", "b"], ReadAccess::All).await,
        [r#""a" "t1" 1"#, r#""b" "t2" 10"#],
        "pending edit and pending delete must not leak into sequenced lastRevision"
    );

    sqlx::query("SELECT pg_advisory_unlock(liberty_write.seq_lock_class(), $1)")
        .bind(lake.ds.id)
        .execute(&mut *blocker)
        .await
        .unwrap();
    drop(blocker);
    lake.sequenced().await;

    assert_eq!(
        last_rev(&lake, &["a", "b"], ReadAccess::All).await,
        [r#""a" "t3" 99"#, r#""b" "t2" 10"#],
        "after sequencing: live a is t3, deleted b returns pre-delete t2"
    );
}
