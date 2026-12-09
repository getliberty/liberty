//! A concurrent history seen by listeners on two nodes (plan W9, review
//! focus 5): clients on both nodes write the same documents at once; each
//! node's listener gets every sequenced document change exactly once, in
//! one order on both nodes, and per document the events form one chain
//! (`previousRev` is the `resultRev` before it). Human review:
//! concurrency.

use std::collections::{HashMap, HashSet};

use liberty_core::ListenLimits;
use liberty_listen::Hub;
use liberty_store::{CommitError, Seq, Store};
use serde_json::Value as Json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{Lake, Listener, OPTIONS, events, sequenced, try_commit};

const IDS: [&str; 3] = ["a", "drafts.a", "b"];
const CLIENTS: usize = 6;
const COMMITS: usize = 10;

/// Commit `n` of client `client`: a write that cannot be refused by the
/// state it meets (an upsert-and-increment or a delete), so only a
/// conflict past the retries can refuse it.
fn mutations(client: usize, n: usize) -> String {
    let id = IDS[(client + n) % IDS.len()];
    if (client * 7 + n).is_multiple_of(5) {
        format!(r#"[{{"delete":{{"id":"{id}"}}}}]"#)
    } else {
        format!(
            r#"[{{"createIfNotExists":{{"_id":"{id}","_type":"t","n":0}}}},
                {{"patch":{{"id":"{id}","inc":{{"n":1}}}}}}]"#
        )
    }
}

async fn send(store: &Store, lake: &Lake, txn: String, mutations: &str) {
    match try_commit(store, &lake.ds, &txn, mutations).await {
        Ok(_) | Err(CommitError::Conflict) => {}
        Err(other) => panic!("{txn}: {other:?}"),
    }
}

#[sqlx::test]
async fn listeners_on_two_nodes_see_one_chain_per_document_exactly_once(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = std::sync::Arc::new(Lake::new(pool, &connect).await);
    let other = Store::from_pool(
        PgPoolOptions::new()
            .max_connections(8)
            .connect_lazy_with(connect.clone()),
        OPTIONS,
    )
    .unwrap();
    let other_hub = Hub::new(other.clone(), ListenLimits::DEFAULT);
    let mut here = lake.listen(with_result()).await;
    let mut there = other_hub
        .subscribe(&lake.ds, with_result().to_spec(), None)
        .await
        .unwrap();
    let clients: Vec<_> = (0..CLIENTS)
        .map(|client| {
            let store = if client % 2 == 0 {
                lake.store.clone()
            } else {
                other.clone()
            };
            let lake = std::sync::Arc::clone(&lake);
            tokio::spawn(async move {
                for n in 0..COMMITS {
                    send(
                        &store,
                        &lake,
                        format!("c{client}-{n}"),
                        &mutations(client, n),
                    )
                    .await;
                }
            })
        })
        .collect();
    for client in clients {
        client.await.unwrap();
    }

    let head = lake.store.log_head(&lake.ds).await.unwrap();
    sequenced(&lake, head.get()).await;
    let log = lake
        .store
        .log_since(&lake.ds, Seq::ORIGIN, 1000)
        .await
        .unwrap();
    let changes: Vec<(String, String)> = log
        .iter()
        .flat_map(|entry| {
            entry
                .documents
                .iter()
                .map(|doc| (entry.txn.to_string(), doc.id.to_string()))
        })
        .collect();
    let seen = events(&mut here, changes.len()).await;
    assert_eq!(
        seen,
        events(&mut there, changes.len()).await,
        "nodes differ"
    );
    let delivered: Vec<(String, String)> = seen
        .iter()
        .map(|event| (text(&event["transactionId"]), text(&event["documentId"])))
        .collect();
    assert_eq!(delivered, changes, "not the log, once, in order");
    assert_eq!(
        delivered.iter().collect::<HashSet<_>>().len(),
        delivered.len(),
        "a change delivered twice"
    );
    one_chain_per_document(&seen);
}

/// Every document, with its body after each change (absent after a
/// delete).
fn with_result() -> Listener {
    let mut listener = Listener::new("*");
    listener.shape.result = true;
    listener
}

/// Per document, each event's `previousRev` is the `resultRev` of the
/// event before it; none before the first and after a delete (an event
/// without a `result`; its `resultRev` is still the deleting transaction).
fn one_chain_per_document(events: &[Json]) {
    let mut last: HashMap<String, Option<String>> = HashMap::new();
    for event in events {
        let id = text(&event["documentId"]);
        let previous = event["previousRev"].as_str().map(str::to_owned);
        let before = last.get(&id).cloned().flatten();
        assert_eq!(previous, before, "broken chain at {event}");
        let exists = event.get("result").is_some();
        let result = exists.then(|| text(&event["resultRev"]));
        last.insert(id, result);
    }
}

fn text(value: &Json) -> String {
    value.as_str().unwrap().to_owned()
}
