//! Listener visibility for content release documents (`_.releases.<id>`) and
//! version documents (`versions.<id>.*`) on Studio's global listener and
//! `sanity::partOfRelease` metadata listener (M5-R3).

use std::time::Duration;

use liberty_testkit::TestStream;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::ok_act;
use crate::data::lake::{ADMIN, HOST, server, store};

const WAIT: Duration = Duration::from_secs(5);

/// Studio's exact global listener URL (`createGlobalListenerStore.ts`).
const GLOBAL_LISTENER: &str = "/v2025-02-19/data/listen/d1?query=*\
    &includeResult=false&includePreviousRevision=false&includeMutations=false\
    &includeAllVersions=true&visibility=query&effectFormat=mendoza&tag=preview.global";

/// Listener matching `sanity::partOfRelease("rel-vis")` (`createReleaseMetadataAggregator.ts`).
const PART_OF_RELEASE_LISTENER: &str = "/v2025-02-19/data/listen/d1\
    ?query=*%5B(sanity%3A%3ApartOfRelease(%22rel-vis%22))%5D\
    &includeResult=true&includeAllVersions=true&visibility=query";

/// Listener without `includeAllVersions`: sees `_.releases.*` and published docs, not `versions.*`.
const NO_VERSIONS_LISTENER: &str =
    "/v2025-02-19/data/listen/d1?query=*&includeResult=false&includeMutations=false";

async fn next_event(stream: &mut TestStream) -> Option<(String, String, Value)> {
    tokio::time::timeout(WAIT, next_named(stream))
        .await
        .ok()
        .flatten()
}

async fn next_named(stream: &mut TestStream) -> Option<(String, String, Value)> {
    loop {
        let block = stream.next_event(WAIT).await?;
        let (mut name, mut id, mut data) = (String::new(), String::new(), Value::Null);
        for line in block.lines() {
            if let Some(value) = line.strip_prefix("event: ") {
                value.clone_into(&mut name);
            } else if let Some(value) = line.strip_prefix("id: ") {
                value.clone_into(&mut id);
            } else if let Some(value) = line.strip_prefix("data: ") {
                data = serde_json::from_str(value).unwrap();
            }
        }
        if !name.is_empty() {
            return Some((name, id, data));
        }
    }
}

async fn collect_txn_events(stream: &mut TestStream, count: usize) -> Vec<Value> {
    let mut events = Vec::with_capacity(count);
    for _ in 0..count {
        let (name, _, data) = next_event(stream)
            .await
            .expect("expected mutation event on listener");
        assert_eq!(name, "mutation", "{data}");
        events.push(data);
    }
    events
}

fn sorted_doc_ids(events: &[Value]) -> Vec<&str> {
    let mut ids: Vec<&str> = events
        .iter()
        .map(|e| e["documentId"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    ids
}

#[sqlx::test]
async fn release_documents_visible_to_global_listener(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let mut global = server.open_stream(HOST, GLOBAL_LISTENER, &[ADMIN]).await;
    let mut rel_filter = server
        .open_stream(HOST, PART_OF_RELEASE_LISTENER, &[ADMIN])
        .await;
    let mut no_ver = server
        .open_stream(HOST, NO_VERSIONS_LISTENER, &[ADMIN])
        .await;
    for stream in [&mut global, &mut rel_filter, &mut no_ver] {
        assert_eq!(next_event(stream).await.unwrap().0, "welcome");
    }

    // 1. Creating a release emits `_.releases.rel-vis` on global with mendoza effects.
    ok_act(
        &server,
        "tx-rel-create",
        json!([{"actionType": "sanity.action.release.create", "releaseId": "rel-vis"}]),
    )
    .await;
    let ev = collect_txn_events(&mut global, 1).await.pop().unwrap();
    assert_eq!(ev["documentId"], "_.releases.rel-vis");
    assert_eq!(ev["transactionId"], "tx-rel-create");
    assert_eq!(ev["transition"], "appear");
    assert!(ev["effects"]["apply"].is_array(), "{ev}");
    assert_eq!(
        collect_txn_events(&mut no_ver, 1).await[0]["documentId"],
        "_.releases.rel-vis"
    );

    // 2. Adding a version emits `versions.rel-vis.item-1` on global + partOfRelease listeners.
    ok_act(
        &server,
        "tx-ver-create",
        json!([{
            "actionType": "sanity.action.document.version.create",
            "publishedId": "item-1",
            "document": {"_id": "versions.rel-vis.item-1", "_type": "note", "title": "Draft"}
        }]),
    )
    .await;
    assert_eq!(
        collect_txn_events(&mut global, 1).await[0]["documentId"],
        "versions.rel-vis.item-1"
    );
    let r_ver = collect_txn_events(&mut rel_filter, 1).await.pop().unwrap();
    assert_eq!(r_ver["documentId"], "versions.rel-vis.item-1");
    assert_eq!(r_ver["result"]["title"], "Draft");

    // 3. Publishing emits all 3 docs in one transaction on global; non-versions only on no_ver.
    ok_act(
        &server,
        "tx-rel-pub",
        json!([{"actionType": "sanity.action.release.publish", "releaseId": "rel-vis"}]),
    )
    .await;
    let pub_events = collect_txn_events(&mut global, 3).await;
    assert_eq!(
        sorted_doc_ids(&pub_events),
        vec!["_.releases.rel-vis", "item-1", "versions.rel-vis.item-1"]
    );
    assert!(
        pub_events
            .iter()
            .all(|e| e["transactionId"] == "tx-rel-pub")
    );
    assert!(pub_events.iter().all(|e| e["transactionTotalEvents"] == 3));

    let no_ver_pub = collect_txn_events(&mut no_ver, 2).await;
    assert_eq!(
        sorted_doc_ids(&no_ver_pub),
        vec!["_.releases.rel-vis", "item-1"]
    );
    assert!(
        no_ver_pub
            .iter()
            .all(|e| e["transactionId"] == "tx-rel-pub")
    );
}
