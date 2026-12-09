//! One change model (decision `2026-12-18-one-change-model`): the same
//! sequenced transactions give the same (document, kind, before, after)
//! to a live listener (the node's document cache warm), to a resumed one
//! (the backfill) and to the webhook worker's cacheless read
//! (`liberty_store::Materializer` with `NoCache`).

use std::sync::Arc;

use liberty_store::{Body, ChangeKind, ChangedTxn, Materializer, NoCache, Seq};
use serde_json::Value as Json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{Lake, Listener, events, sequenced};

/// Create, update, publish, unpublish, a release version, its discard, and
/// a transaction that does several at once.
const WRITES: [(&str, &str); 7] = [
    ("t1", r#"[{"create":{"_id":"drafts.a","_type":"t","n":1}}]"#),
    ("t2", r#"[{"patch":{"id":"drafts.a","set":{"n":2}}}]"#),
    (
        "t3",
        r#"[{"createOrReplace":{"_id":"a","_type":"t","n":2}},{"delete":{"id":"drafts.a"}}]"#,
    ),
    (
        "t4",
        r#"[{"createOrReplace":{"_id":"drafts.a","_type":"t","n":2}},{"delete":{"id":"a"}}]"#,
    ),
    (
        "t5",
        r#"[{"create":{"_id":"versions.r1.a","_type":"t","n":3}}]"#,
    ),
    ("t6", r#"[{"delete":{"id":"versions.r1.a"}}]"#),
    (
        "t7",
        r#"[{"create":{"_id":"b","_type":"t","n":4}},{"patch":{"id":"drafts.a","inc":{"n":1}}}]"#,
    ),
];

/// One change: transaction, document, kind, before, after.
type Row = (String, String, &'static str, Json, Json);

/// A listener's events (filter `*`, both bodies) as rows: its transition
/// is the kind (every change concerns `*`).
fn from_events(got: &[Json]) -> Vec<Row> {
    got.iter()
        .map(|event| {
            let kind = match event["transition"].as_str().unwrap() {
                "appear" => "created",
                "update" => "updated",
                "disappear" => "deleted",
                other => panic!("transition {other}"),
            };
            let side = |name: &str| event.get(name).cloned().unwrap_or(Json::Null);
            (
                event["transactionId"].as_str().unwrap().to_owned(),
                event["documentId"].as_str().unwrap().to_owned(),
                kind,
                side("previous"),
                side("result"),
            )
        })
        .collect()
}

fn kind_name(kind: &ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Created => "created",
        ChangeKind::Updated(_) => "updated",
        ChangeKind::Deleted(_) => "deleted",
    }
}

/// The webhook worker's view: every change read without a cache.
async fn cacheless(lake: &Lake) -> Vec<Row> {
    let entries = lake
        .store
        .log_since(&lake.ds, Seq::ORIGIN, 100)
        .await
        .unwrap();
    let side = |body: Option<&Arc<Body>>| {
        body.map_or(Json::Null, |body| {
            serde_json::from_slice(&body.json).unwrap()
        })
    };
    let bodies = Materializer::new(lake.store.clone(), lake.ds.clone(), Arc::new(NoCache));
    let mut rows = Vec::new();
    for entry in entries {
        let txn = ChangedTxn::<()>::decode(entry).unwrap();
        bodies.fill(&txn, |_| true).await.unwrap();
        for doc in &txn.docs {
            let found = doc.bodies().unwrap();
            rows.push((
                txn.txn.to_string(),
                doc.id_text.to_string(),
                kind_name(&doc.kind),
                side(found.before.as_ref()),
                side(found.after.as_ref()),
            ));
        }
    }
    rows
}

#[sqlx::test]
async fn listen_resume_and_webhooks_see_the_same_changes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let mut listener = Listener::new("*");
    listener.shape.result = true;
    listener.shape.previous = true;
    let mut live = lake.listen(listener).await;
    for (txn, mutations) in WRITES {
        lake.commit(txn, mutations).await;
    }
    sequenced(&lake, WRITES.len() as u64).await;
    let expected = cacheless(&lake).await;
    assert_eq!(expected.len(), 10, "{expected:#?}");
    assert_eq!(
        from_events(&events(&mut live, expected.len()).await),
        expected
    );

    let mut resumed = Listener::new("*");
    resumed.shape.result = true;
    resumed.shape.previous = true;
    resumed.resume = Some("t1#drafts.a".to_owned());
    let mut resumed = lake.listen(resumed).await;
    let rest = from_events(&events(&mut resumed, expected.len() - 1).await);
    assert_eq!(rest, expected[1..]);
    // A sanity anchor: the bodies are the documents, not two equal mistakes.
    assert_eq!(
        (&expected[0].3, &expected[0].4["n"]),
        (&Json::Null, &Json::from(1))
    );
    assert_eq!(
        (&expected[9].3["n"], &expected[9].4["n"]),
        (&Json::from(2), &Json::from(3))
    );
}
