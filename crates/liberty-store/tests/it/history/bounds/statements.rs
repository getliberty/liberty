//! SQL round trips per history page, observed at the real store boundary.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::TryStreamExt;
use liberty_store::{PoolObserver, ReadAccess, StatementEvent, TransactionsRequest};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::filter_grant;
use crate::history::support::{all, ids, lake, listed, seq};

#[derive(Debug, Default)]
struct Statements(AtomicUsize);

impl PoolObserver for Statements {
    fn on_acquire(&self, _: &'static str, _: Duration) {}
    fn on_timeout(&self, _: &'static str) {}
    fn on_statement(&self, _: &StatementEvent<'_>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn empty_history_never_fetches_payload(pool: PgPoolOptions, connect: PgConnectOptions) {
    let mut lake = lake(pool, &connect, &[]).await;
    let calls = Arc::new(Statements::default());
    lake.store = lake.store.with_pool_observer(calls.clone());
    assert_eq!(listed(&lake, ReadAccess::All, all()).await, Vec::new());
    assert_eq!(calls.0.load(Ordering::Relaxed), 1, "only the head");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn grant_history_batches_only_candidates(pool: PgPoolOptions, connect: PgConnectOptions) {
    let seed: Vec<_> = (0..65)
        .map(|i| json!({"create":{"_id":format!("d{i:02}"),"_type":"post","visible":i%2==0}}))
        .collect();
    let text = serde_json::to_string(&seed).unwrap();
    let mut lake = lake(pool, &connect, &[("seed", "u1", &text)]).await;
    let calls = Arc::new(Statements::default());
    lake.store = lake.store.with_pool_observer(calls.clone());
    let access = ReadAccess::Granted(filter_grant("visible == true"));
    let full = listed(&lake, access.clone(), all()).await;
    let expected = (0..65)
        .step_by(2)
        .map(|i| format!("d{i:02}"))
        .collect::<Vec<_>>();
    assert_eq!(full, [("seed".to_owned(), expected)]);
    let wide = calls.0.swap(0, Ordering::Relaxed);
    let request = TransactionsRequest {
        ids: Some(ids(&["d00", "d31", "d64"])),
        identified_only: true,
        ..all()
    };
    let sparse = listed(&lake, access, request).await;
    assert_eq!(
        sparse,
        [("seed".to_owned(), vec!["d00".to_owned(), "d64".to_owned()])]
    );
    let narrow = calls.0.load(Ordering::Relaxed);
    eprintln!("history statements: wide {wide}, sparse {narrow}");
    // Head, positions, payload, then at most five bounded reads or one sparse read.
    assert!(wide <= 8 && narrow <= 4, "wide {wide}, sparse {narrow}");
}

/// Alternate all four grant transitions across multiple batches. Only
/// changes whose two sides are visible can pass raw mutation text through.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn mixed_visibility_preserves_order_across_batches(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut expected = Vec::new();
    let mut patches = Vec::new();
    let mut replacements = Vec::new();
    for i in 0..35 {
        let id = format!("p{i:02}");
        let was = i % 2 == 0;
        let now = i % 4 < 2;
        let first = if was { "before" } else { "hidden-before" };
        let last = if now { "after" } else { "hidden-after" };
        before.push(json!({"create":{"_id":id,"_type":"post","visible":was,"title":first}}));
        after.push(json!({"patch":{"id":id,"set":{"visible":now,"title":last}}}));
        if was || now {
            expected.push(id.clone());
        }
        match (was, now) {
            (true, true) => patches.push(id),
            (false, true) => replacements.push(("createOrReplace", "_id", id)),
            (true, false) => replacements.push(("delete", "id", id)),
            (false, false) => {}
        }
    }
    let seed = serde_json::to_string(&before).unwrap();
    let edits = serde_json::to_string(&after).unwrap();
    let lake = lake(pool, &connect, &[("t1", "u", &seed), ("t2", "u", &edits)]).await;
    let access = ReadAccess::Granted(filter_grant("visible == true"));
    let request = TransactionsRequest {
        from: Some(seq(&lake, "t2").await),
        mutations: true,
        ..all()
    };
    let mut stream = lake
        .store
        .history_transactions(&lake.ds, access, request)
        .into_stream();
    let txn = stream.try_next().await.unwrap().unwrap();
    assert!(stream.try_next().await.unwrap().is_none());
    assert_eq!(
        txn.documents
            .iter()
            .map(|d| d.id.to_string())
            .collect::<Vec<_>>(),
        expected
    );
    assert!(txn.documents.iter().all(|d| !d.effects.contains("hidden-")));
    let mutations = txn.mutations.unwrap();
    assert!(!mutations.contains("hidden-"));
    let ops: Vec<Value> = serde_json::from_str(&mutations).unwrap();
    assert_eq!(ops.len(), expected.len());
    let raw = patches.into_iter().map(|id| ("patch", "id", id));
    for (op, (kind, key, id)) in ops.iter().zip(raw.chain(replacements)) {
        assert_eq!(op[kind][key], id);
    }
}
