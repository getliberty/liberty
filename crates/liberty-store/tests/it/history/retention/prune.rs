//! History retention squashing (`createSquashed`) and beyond-retention absence
//! tests.

use std::num::NonZeroUsize;

use futures_util::TryStreamExt;
use liberty_core::Timestamp;
use liberty_store::{EventsRequest, HistoryPoint, ReadAccess, TransactionsRequest};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{
    backdate_txns, commit_one, drain_maintenance, no_snapshot_limits, seed_retention_lake,
    set_retention,
};
use crate::commit::fixture::Lake;
use crate::history::support::{all, ids, lake};

fn n_text(v: &Value) -> Option<String> {
    v.get("n").map(Value::to_json_string)
}

async fn txn_time(lake: &Lake, txn: &str) -> time::OffsetDateTime {
    sqlx::query_scalar(
        "SELECT committed_at FROM public.txn_index WHERE dataset_id = $1 AND txn_id = $2",
    )
    .bind(lake.ds.id)
    .bind(txn)
    .fetch_one(&lake.db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn retention_squashes_older_transactions_into_create_squashed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = seed_retention_lake(pool, &connect).await;
    drain_maintenance(&lake, no_snapshot_limits()).await;

    let req = TransactionsRequest {
        mutations: true,
        ..all()
    };
    let txns: Vec<_> = lake
        .store
        .history_transactions(&lake.ds, ReadAccess::All, req)
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    let txn_ids: Vec<&str> = txns.iter().map(|t| t.txn.as_str()).collect();
    assert!(!txn_ids.contains(&"t2"), "intermediate edit t2 pruned");
    assert_eq!(txn_ids.last().copied(), Some("t4"), "recent t4 kept");

    let mut squashed = Vec::new();
    for txn in txns.iter().filter(|t| t.txn.as_str() != "t4") {
        let parsed: serde_json::Value =
            serde_json::from_str(txn.mutations.as_deref().unwrap()).unwrap();
        for item in parsed.as_array().unwrap() {
            let cs = &item["createSquashed"];
            assert!(cs.is_object(), "expected createSquashed in {item}");
            squashed.push((
                cs["document"]["_id"].as_str().unwrap().to_owned(),
                cs["document"]["n"].as_i64().unwrap(),
                cs["createdBy"].as_str().unwrap().to_owned(),
                cs["authors"].clone(),
            ));
        }
    }
    squashed.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(
        squashed,
        vec![
            (
                "a".to_owned(),
                3,
                "u1".to_owned(),
                serde_json::json!(["u1", "u2"])
            ),
            (
                "b".to_owned(),
                10,
                "u1".to_owned(),
                serde_json::json!(["u1"])
            ),
        ]
    );

    let at_t4 = lake
        .store
        .documents_at(
            &lake.ds,
            ReadAccess::All,
            &ids(&["a", "b", "c"]),
            &HistoryPoint::Revision("t4".parse().unwrap()),
        )
        .await
        .unwrap();
    let got: Vec<_> = at_t4.iter().filter_map(n_text).collect();
    assert_eq!(got, ["4", "10"]);

    let page = lake
        .store
        .document_events(
            &lake.ds,
            ReadAccess::All,
            &EventsRequest {
                id: "a".parse().unwrap(),
                limit: NonZeroUsize::new(10).unwrap(),
                before: None,
            },
        )
        .await
        .unwrap();
    assert!(
        page.events.len() >= 2,
        "expected create + update events across squashed boundary, got {:?}",
        page.events
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn revision_beyond_retention_is_absent(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = seed_retention_lake(pool, &connect).await;
    let (t1_time, t4_time) = (txn_time(&lake, "t1").await, txn_time(&lake, "t4").await);
    drain_maintenance(&lake, no_snapshot_limits()).await;

    for old_rev in ["t1", "t2", "t3"] {
        let docs = lake
            .store
            .documents_at(
                &lake.ds,
                ReadAccess::All,
                &ids(&["a", "b", "c"]),
                &HistoryPoint::Revision(old_rev.parse().unwrap()),
            )
            .await
            .unwrap();
        assert!(docs.is_empty(), "pruned revision {old_rev} must be absent");
    }
    let old_time = lake
        .store
        .documents_at(
            &lake.ds,
            ReadAccess::All,
            &ids(&["a", "b"]),
            &HistoryPoint::Time(Timestamp::try_from(t1_time).unwrap()),
        )
        .await
        .unwrap();
    assert!(old_time.is_empty(), "time before retention must be absent");
    let recent = lake
        .store
        .documents_at(
            &lake.ds,
            ReadAccess::All,
            &ids(&["a", "b"]),
            &HistoryPoint::Time(Timestamp::try_from(t4_time).unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(recent.len(), 2, "time within retention returns live docs");
}

/// Multi-pass retention re-squashes a multi-document prior `createSquashed`
/// row where doc `a` is edited in pass 2 and sibling `b` is untouched: `b`
/// survives at its original `seq`, `a` preserves `createdBy`/`createdAt`/
/// `authors`, and `document_after` matches post-retention revisions for both.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn multi_pass_retention_preserves_untouched_sibling_and_attribution(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let initial: &[(&str, &str, &str)] = &[(
        "t1",
        "u1",
        r#"[{"create":{"_id":"a","_type":"post","n":1}},{"create":{"_id":"b","_type":"post","n":10}}]"#,
    )];
    let lake = lake(pool, &connect, initial).await;
    backdate_txns(&lake.db, lake.ds.id, &["t1"], 20).await;
    let t1_created_at = Timestamp::try_from(txn_time(&lake, "t1").await)
        .unwrap()
        .event_text();
    commit_one(&lake, "t2", "u2", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#).await;
    backdate_txns(&lake.db, lake.ds.id, &["t2"], 10).await;
    commit_one(&lake, "t3", "u3", r#"[{"patch":{"id":"a","set":{"n":3}}}]"#).await;

    // Pass 1: squash t1 only (retention 15 days).
    set_retention(&lake.db, lake.ds.id, "15 days").await;
    drain_maintenance(&lake, no_snapshot_limits()).await;

    // Pass 2: expire t2 too (retention 5 days), re-squashing prior t1 row.
    set_retention(&lake.db, lake.ds.id, "5 days").await;
    drain_maintenance(&lake, no_snapshot_limits()).await;

    let req = TransactionsRequest {
        mutations: true,
        ..all()
    };
    let txns: Vec<_> = lake
        .store
        .history_transactions(&lake.ds, ReadAccess::All, req)
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    let mut by_doc = std::collections::HashMap::new();
    for txn in txns.iter().filter(|t| t.txn.as_str() != "t3") {
        let parsed: serde_json::Value =
            serde_json::from_str(txn.mutations.as_deref().unwrap()).unwrap();
        for item in parsed.as_array().unwrap() {
            let cs = &item["createSquashed"];
            let id = cs["document"]["_id"].as_str().unwrap().to_owned();
            by_doc.insert(id, (txn.seq.get(), cs.clone()));
        }
    }
    let (b_seq, b_cs) = &by_doc["b"];
    assert_eq!(*b_seq, 1, "untouched sibling b survives at original seq 1");
    assert_eq!(b_cs["document"]["n"], 10);
    assert_eq!(b_cs["createdBy"], "u1");
    assert_eq!(b_cs["authors"], serde_json::json!(["u1"]));

    let (a_seq, a_cs) = &by_doc["a"];
    assert_eq!(*a_seq, 2, "edited doc a advances to seq 2");
    assert_eq!(a_cs["document"]["n"], 2);
    assert_eq!(a_cs["createdBy"], "u1", "createdBy preserved across passes");
    assert_eq!(a_cs["createdAt"], t1_created_at, "createdAt preserved");
    assert_eq!(a_cs["authors"], serde_json::json!(["u1", "u2"]));

    let at_t3 = lake
        .store
        .documents_at(
            &lake.ds,
            ReadAccess::All,
            &ids(&["a", "b"]),
            &HistoryPoint::Revision("t3".parse().unwrap()),
        )
        .await
        .unwrap();
    let got: Vec<_> = at_t3.iter().filter_map(n_text).collect();
    assert_eq!(got, ["3", "10"]);
}
