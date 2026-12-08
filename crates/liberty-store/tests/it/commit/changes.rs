//! `Materializer` without a cache (the webhook worker's): each document a
//! sequenced transaction wrote, with its kind and its bodies on either side.

use std::sync::Arc;

use liberty_store::{Body, ChangeKind, ChangedTxn, Materializer, NoCache, Seq};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::Lake;

/// `body.n` as JSON text, or `-` for no body.
fn n(body: Option<&Arc<Body>>) -> String {
    body.map_or_else(
        || "-".to_owned(),
        |body| body.value.get("n").unwrap().to_json_string(),
    )
}

/// The kind's name.
fn kind(kind: &ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Created => "created",
        ChangeKind::Updated(_) => "updated",
        ChangeKind::Deleted(_) => "deleted",
    }
}

/// (id, kind, before.n, after.n) of each change.
fn summary(txn: &ChangedTxn) -> Vec<(String, &'static str, String, String)> {
    txn.docs
        .iter()
        .map(|doc| {
            let bodies = doc.bodies().unwrap();
            let (before, after) = (bodies.before.as_ref(), bodies.after.as_ref());
            (doc.id.to_string(), kind(&doc.kind), n(before), n(after))
        })
        .collect()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn each_change_has_its_kind_and_both_bodies(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let writes = [
        (
            "t1",
            r#"[{"create":{"_id":"a","_type":"t","n":1}},{"create":{"_id":"b","_type":"t","n":5}}]"#,
        ),
        ("t2", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#),
        (
            "t3",
            r#"[{"patch":{"id":"a","set":{"n":3}}},{"delete":{"id":"b"}}]"#,
        ),
    ];
    for (txn, mutations) in writes {
        lake.commit(txn, mutations).await.unwrap();
    }
    lake.sequenced().await;
    let entries = lake
        .store
        .log_since(&lake.ds, Seq::ORIGIN, 10)
        .await
        .unwrap();
    let bodies = Materializer::new(lake.store.clone(), lake.ds.clone(), Arc::new(NoCache));
    let mut seen = Vec::new();
    for entry in entries {
        let txn = ChangedTxn::decode(entry).unwrap();
        bodies.fill(&txn, |_| true).await.unwrap();
        seen.push(summary(&txn));
    }
    let change = |id: &str, kind, before: &str, after: &str| {
        (id.to_owned(), kind, before.to_owned(), after.to_owned())
    };
    assert_eq!(
        seen,
        [
            vec![
                change("a", "created", "-", "1"),
                change("b", "created", "-", "5"),
            ],
            vec![change("a", "updated", "1", "2")],
            vec![
                change("a", "updated", "2", "3"),
                change("b", "deleted", "5", "-"),
            ],
        ]
    );
}
