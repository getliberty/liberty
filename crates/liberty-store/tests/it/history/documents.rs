//! Documents at a revision or a time: each id as the last sequenced
//! transaction at or before the point left it.

use std::collections::HashMap;

use futures_util::TryStreamExt;
use liberty_core::Timestamp;
use liberty_store::{HistoryPoint, ReadAccess};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{all, ids, lake};
use crate::commit::fixture::Lake;

const LOG: &[(&str, &str, &str)] = &[
    (
        "t1",
        "u1",
        r#"[{"create":{"_id":"drafts.a","_type":"t","n":1}}]"#,
    ),
    ("t2", "u1", r#"[{"patch":{"id":"drafts.a","set":{"n":2}}}]"#),
    (
        "t3",
        "u1",
        r#"[{"delete":{"id":"drafts.a"}},{"createOrReplace":{"_id":"a","_type":"t","n":2}}]"#,
    ),
    (
        "t4",
        "u1",
        r#"[{"create":{"_id":"versions.r1.a","_type":"t","n":4}}]"#,
    ),
    ("t5", "u1", r#"[{"patch":{"id":"a","set":{"n":5}}}]"#),
];

/// `(_id, _rev, n)` of each document at `rev`.
async fn at(lake: &Lake, id_list: &[&str], rev: &str, access: ReadAccess) -> Vec<String> {
    let point = HistoryPoint::Revision(rev.parse().unwrap());
    let found = lake
        .store
        .documents_at(&lake.ds, access, &ids(id_list), &point)
        .await
        .unwrap();
    found.iter().map(summary).collect()
}

fn summary(body: &Value) -> String {
    let object = body.as_object().unwrap();
    let field = |key| {
        object
            .get(key)
            .map_or("-".to_owned(), Value::to_json_string)
    };
    format!("{} {} {}", field("_id"), field("_rev"), field("n"))
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn documents_at_revision(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LOG).await;
    assert_eq!(
        at(&lake, &["a", "drafts.a"], "t2", ReadAccess::All).await,
        [r#""drafts.a" "t2" 2"#]
    );
    assert_eq!(
        at(&lake, &["a", "drafts.a"], "t3", ReadAccess::All).await,
        [r#""a" "t3" 2"#],
        "the draft is gone after the publish"
    );
}

/// Studio asks for the published id, the draft and a version at once.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn comma_ids_mixed_published_draft_version(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LOG).await;
    assert_eq!(
        at(
            &lake,
            &["a", "drafts.a", "versions.r1.a"],
            "t4",
            ReadAccess::All
        )
        .await,
        [r#""a" "t3" 2"#, r#""versions.r1.a" "t4" 4"#]
    );
    assert_eq!(
        at(&lake, &["versions.r1.a", "a", "a"], "t5", ReadAccess::All).await,
        [r#""versions.r1.a" "t4" 4"#, r#""a" "t5" 5"#],
        "request order, each id once"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn unknown_revision_is_absent(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LOG).await;
    assert_eq!(
        at(&lake, &["a", "drafts.a"], "nope", ReadAccess::All)
            .await
            .len(),
        0
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn documents_at_hide_drafts_from_anonymous(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LOG).await;
    assert_eq!(
        at(&lake, &["drafts.a"], "t2", ReadAccess::PublicRootIds)
            .await
            .len(),
        0
    );
    assert_eq!(
        at(&lake, &["a", "drafts.a"], "t5", ReadAccess::PublicRootIds).await,
        [r#""a" "t5" 5"#]
    );
}

/// When each transaction of the lake's log committed, by transaction id.
async fn commit_times(lake: &Lake) -> HashMap<String, Timestamp> {
    let listed: Vec<_> = lake
        .store
        .history_transactions(&lake.ds, ReadAccess::All, all())
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    listed
        .into_iter()
        .map(|txn| (txn.txn.to_string(), txn.committed_at))
        .collect()
}

/// `at` shifted by `micros` microseconds.
fn shifted(at: Timestamp, micros: i64) -> Timestamp {
    let nanos = at.to_offset_date_time().unix_timestamp_nanos();
    Timestamp::from_micros(i64::try_from(nanos / 1000).unwrap() + micros).unwrap()
}

/// `(_id, _rev, n)` of each document at `time`.
async fn at_time(
    lake: &Lake,
    id_list: &[&str],
    time: Timestamp,
    access: ReadAccess,
) -> Vec<String> {
    let point = HistoryPoint::Time(time);
    let found = lake
        .store
        .documents_at(&lake.ds, access, &ids(id_list), &point)
        .await
        .unwrap();
    found.iter().map(summary).collect()
}

/// `time=`: each id as the last transaction committed at or before the
/// instant left it (inclusive); an id not yet created, or deleted by
/// then, is absent.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn documents_at_time(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LOG).await;
    let times = commit_times(&lake).await;
    let family = ["a", "drafts.a", "versions.r1.a"];
    let all = ReadAccess::All;
    let before = at_time(&lake, &family, shifted(times["t1"], -1), all.clone()).await;
    assert!(before.is_empty(), "before creation: {before:?}");
    assert_eq!(
        at_time(&lake, &family, times["t1"], all.clone()).await,
        [r#""drafts.a" "t1" 1"#],
        "exactly at a commit includes it"
    );
    assert_eq!(
        at_time(&lake, &family, shifted(times["t3"], -1), all.clone()).await,
        [r#""drafts.a" "t2" 2"#],
        "between two edits"
    );
    assert_eq!(
        at_time(&lake, &family, times["t3"], all.clone()).await,
        [r#""a" "t3" 2"#],
        "the publish deleted the draft"
    );
    assert_eq!(
        at_time(&lake, &family, shifted(times["t5"], 1), all).await,
        [r#""a" "t5" 5"#, r#""versions.r1.a" "t4" 4"#],
        "several ids, in request order"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn documents_at_time_hide_drafts_from_anonymous(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, &connect, LOG).await;
    let times = commit_times(&lake).await;
    let anonymous = ReadAccess::PublicRootIds;
    let hidden = at_time(&lake, &["drafts.a"], times["t2"], anonymous.clone()).await;
    assert_eq!(hidden, Vec::<String>::new(), "drafts never anonymous");
    assert_eq!(
        at_time(&lake, &["a", "drafts.a"], times["t5"], anonymous).await,
        [r#""a" "t5" 5"#]
    );
}
