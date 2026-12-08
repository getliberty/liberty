//! Which transactions a history transactions read lists, in which order.

use std::num::NonZeroU64;

use futures_util::TryStreamExt;
use liberty_core::Timestamp;
use liberty_store::{ReadAccess, TransactionsRequest};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{all, ids, lake, listed, seq};
use crate::write::call::{Family, Write, commit_txn};

const CREATE_A: &str = r#"[{"create":{"_id":"drafts.a","_type":"t","n":1}}]"#;
const EDIT_A: &str = r#"[{"patch":{"id":"drafts.a","set":{"n":2}}}]"#;
const CREATE_B: &str = r#"[{"create":{"_id":"b","_type":"t"}}]"#;
const PUBLISH_A: &str =
    r#"[{"delete":{"id":"drafts.a"}},{"createOrReplace":{"_id":"a","_type":"t","n":2}}]"#;

/// t1 creates `drafts.a` (u1), t2 creates `b` (u2), t3 edits `drafts.a`
/// (u1), t4 publishes `a` (u2), t5 creates `versions.r1.a` (u1).
const LOG: &[(&str, &str, &str)] = &[
    ("t1", "u1", CREATE_A),
    ("t2", "u2", CREATE_B),
    ("t3", "u1", EDIT_A),
    ("t4", "u2", PUBLISH_A),
    (
        "t5",
        "u1",
        r#"[{"create":{"_id":"versions.r1.a","_type":"t"}}]"#,
    ),
];

fn for_ids(texts: &[&str], identified_only: bool) -> TransactionsRequest {
    TransactionsRequest {
        ids: Some(ids(texts)),
        identified_only,
        ..all()
    }
}

fn txns(listed: &[(String, Vec<String>)]) -> Vec<&str> {
    listed.iter().map(|(txn, _)| txn.as_str()).collect()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn transactions_for_document_ids_in_commit_order(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, &connect, LOG).await;
    let read = listed(&lake, ReadAccess::All, for_ids(&["a", "drafts.a"], true)).await;
    assert_eq!(txns(&read), ["t1", "t3", "t4"]);
    assert_eq!(read[2].1, ["a", "drafts.a"], "documents in id order");
    let every = listed(&lake, ReadAccess::All, all()).await;
    assert_eq!(txns(&every), ["t1", "t2", "t3", "t4", "t5"]);
    let version = listed(&lake, ReadAccess::All, for_ids(&["versions.r1.a"], true)).await;
    assert_eq!(txns(&version), ["t5"]);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn select_inclusive_from_and_to_transaction(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LOG).await;
    let request = TransactionsRequest {
        from: Some(seq(&lake, "t1").await),
        to: Some(seq(&lake, "t3").await),
        ..for_ids(&["drafts.a"], true)
    };
    assert_eq!(
        txns(&listed(&lake, ReadAccess::All, request).await),
        ["t1", "t3"]
    );
    let open = TransactionsRequest {
        from: Some(seq(&lake, "t3").await),
        ..all()
    };
    assert_eq!(
        txns(&listed(&lake, ReadAccess::All, open).await),
        ["t3", "t4", "t5"]
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn select_reverse_and_limit(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LOG).await;
    let newest = |limit| TransactionsRequest {
        reverse: true,
        limit: NonZeroU64::new(limit),
        ..all()
    };
    assert_eq!(
        txns(&listed(&lake, ReadAccess::All, newest(2)).await),
        ["t5", "t4"]
    );
    let ids = TransactionsRequest {
        reverse: true,
        limit: NonZeroU64::new(2),
        ..for_ids(&["drafts.a"], true)
    };
    assert_eq!(
        txns(&listed(&lake, ReadAccess::All, ids).await),
        ["t4", "t3"]
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn select_authors_filter(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LOG).await;
    let by_u2 = TransactionsRequest {
        authors: Some(vec!["u2".to_owned()]),
        ..all()
    };
    assert_eq!(
        txns(&listed(&lake, ReadAccess::All, by_u2).await),
        ["t2", "t4"]
    );
    let ids_by_u1 = TransactionsRequest {
        authors: Some(vec!["u1".to_owned()]),
        ..for_ids(&["drafts.a"], true)
    };
    assert_eq!(
        txns(&listed(&lake, ReadAccess::All, ids_by_u1).await),
        ["t1", "t3"]
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn time_window_by_committed_at(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LOG).await;
    let every: Vec<_> = lake
        .store
        .history_transactions(&lake.ds, ReadAccess::All, all())
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    let at: Vec<Timestamp> = every.iter().map(|txn| txn.committed_at).collect();
    let window = TransactionsRequest {
        from_time: Some(at[1]),
        to_time: Some(at[3]),
        ..all()
    };
    assert_eq!(
        txns(&listed(&lake, ReadAccess::All, window).await),
        ["t2", "t3", "t4"]
    );
}

/// A read lists the log as it stood when it started, also when its `to`
/// lies past the head: a transaction sequenced between its pages is not in
/// it (review W13 S4).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_read_past_the_head_is_a_snapshot(pool: PgPoolOptions, connect: PgConnectOptions) {
    use futures_util::StreamExt;
    let lake = crate::commit::fixture::Lake::new(pool, &connect).await;
    let create = |i: usize| format!(r#"[{{"create":{{"_id":"d{i}","_type":"t"}}}}]"#);
    for i in 0..65 {
        lake.commit(&format!("t{i}"), &create(i)).await.unwrap();
    }
    lake.sequenced().await;
    let request = TransactionsRequest {
        to: Some(liberty_store::Seq::from(1_000_000)),
        ..all()
    };
    let mut read = lake
        .store
        .history_transactions(&lake.ds, ReadAccess::All, request)
        .into_stream();
    let first = read.next().await.unwrap().unwrap();
    assert_eq!(first.txn.as_str(), "t0");
    lake.commit("late", &create(65)).await.unwrap();
    lake.sequenced().await;
    let rest: Vec<_> = read.try_collect().await.unwrap();
    assert_eq!(rest.len(), 64, "the late transaction is not listed");
}

/// A sequenced transaction whose log row is gone is an error, never a
/// transaction silently left out (review W13 S5).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_lost_log_row_is_an_error(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LOG).await;
    sqlx::query("DELETE FROM txn_log WHERE txn_id = 't2'")
        .execute(&lake.db)
        .await
        .unwrap();
    let read: Result<Vec<_>, _> = lake
        .store
        .history_transactions(&lake.ds, ReadAccess::All, all())
        .into_stream()
        .try_collect()
        .await;
    assert!(read.is_err(), "{read:?}");
}

/// A committed transaction the sequencer has not stamped is in no history
/// answer (history lists the sequenced log only, as the listener tails it).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn history_lists_sequenced_transactions_only(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, &LOG[..1]).await;
    let mut conn = lake.db.acquire().await.unwrap();
    let family = Family {
        bases: &["c"],
        read: &[],
    };
    let write = Write {
        op: "c",
        id: "c",
        expected: "",
    };
    commit_txn(&mut conn, lake.ds.id, "pending", &family, &[write])
        .await
        .unwrap();
    assert_eq!(lake.rows("txn_seq", "pending").await, 0, "still pending");
    assert_eq!(txns(&listed(&lake, ReadAccess::All, all()).await), ["t1"]);
    assert_eq!(
        txns(&listed(&lake, ReadAccess::All, for_ids(&["c"], true)).await),
        [] as [&str; 0]
    );
}

/// Anonymous callers never see drafts: not as a listed id, not by asking
/// for one.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn history_respects_read_access(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LOG).await;
    let public = listed(&lake, ReadAccess::PublicRootIds, all()).await;
    assert_eq!(txns(&public), ["t2", "t4"]);
    assert_eq!(public[1].1, ["a"]);
    let drafts = listed(
        &lake,
        ReadAccess::PublicRootIds,
        for_ids(&["drafts.a"], false),
    )
    .await;
    assert!(drafts.is_empty(), "{drafts:?}");
    assert_eq!(listed(&lake, ReadAccess::Nothing, all()).await.len(), 0);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn mutations_are_the_executed_ones_naming_listed_documents(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, &connect, LOG).await;
    let request = TransactionsRequest {
        mutations: true,
        to: Some(seq(&lake, "t4").await),
        from: Some(seq(&lake, "t4").await),
        ..for_ids(&["drafts.a"], true)
    };
    let read: Vec<_> = lake
        .store
        .history_transactions(&lake.ds, ReadAccess::All, request)
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    let mutations = read[0].mutations.as_deref().unwrap();
    assert!(mutations.contains(r#""delete""#), "{mutations}");
    assert!(!mutations.contains("createOrReplace"), "{mutations}");
    let effects = &read[0].documents[0].effects;
    assert!(
        effects.starts_with(r#"{"apply":[0,null]"#),
        "a delete is `[0,null]`: {effects}"
    );
}
