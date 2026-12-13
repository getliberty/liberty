//! Listen streams the log: a commit through `/data/mutate` reaches open
//! listeners as `mutation` events, a resume continues after the client's
//! last event, and events pass the caller's read access (SEC-6, human
//! review).

mod export;

use std::time::Duration;

use liberty_core::{AclMode, DatasetScope};
use liberty_testkit::{TestServer, TestStream};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::lake::{ADMIN, HOST, dataset_in, server, store};

/// Longer than a tailer needs after a commit (it is woken by `NOTIFY`).
const WAIT: Duration = Duration::from_secs(5);

/// `(event name, id, data)` of the next SSE event of `stream` that is not
/// a keep-alive comment; `None` when none comes within [`WAIT`].
pub(super) async fn next(stream: &mut TestStream) -> Option<(String, String, serde_json::Value)> {
    tokio::time::timeout(WAIT, named(stream))
        .await
        .ok()
        .flatten()
}

/// The next named event, skipping keep-alives; `None` at the stream's end.
async fn named(stream: &mut TestStream) -> Option<(String, String, serde_json::Value)> {
    loop {
        let block = stream.next_event(WAIT).await?;
        let (mut name, mut id, mut data) = (String::new(), String::new(), json!(null));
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

/// Commits `mutations` into `dataset` as the administrator.
pub(super) async fn commit(
    server: &TestServer,
    dataset: &str,
    txn: &str,
    mutations: serde_json::Value,
) {
    let body = json!({"mutations": mutations, "transactionId": txn}).to_string();
    let path = format!("/v2025-02-19/data/mutate/{dataset}");
    let response = server.send("POST", HOST, &path, &[ADMIN], &body).await;
    assert_eq!(response.status, http::StatusCode::OK, "{}", response.json());
}

const PAIR: &str = "/v2025-02-19/data/listen/d1?query=*%5B_id%20in%20%24ids%5D\
    &%24ids=%5B%22a%22%2C%22drafts.a%22%5D&effectFormat=mendoza&includeResult=false";

#[sqlx::test]
async fn listener_receives_its_commit_as_mutation_events(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let mut stream = server.open_stream(HOST, PAIR, &[ADMIN]).await;
    assert_eq!(next(&mut stream).await.unwrap().0, "welcome");
    commit(
        &server,
        "d1",
        "t1",
        json!([{"create": {"_id": "drafts.a", "_type": "post"}}]),
    )
    .await;
    let (name, id, data) = next(&mut stream).await.expect("a mutation event");
    assert_eq!((name.as_str(), id.as_str()), ("mutation", "t1#drafts.a"));
    assert_eq!(data["transactionId"], "t1");
    assert_eq!(data["resultRev"], "t1");
    assert_eq!(data["transactionTotalEvents"], 1);
    assert!(data["effects"]["apply"].is_array(), "{data}");
    assert!(data.get("result").is_none(), "{data}");
}

#[sqlx::test]
async fn resume_after_a_known_event_sends_welcomeback_then_the_rest(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let mut live = server.open_stream(HOST, PAIR, &[ADMIN]).await;
    assert_eq!(next(&mut live).await.unwrap().0, "welcome");
    let both = json!([
        {"create": {"_id": "drafts.a", "_type": "post"}},
        {"create": {"_id": "a", "_type": "post"}}
    ]);
    commit(&server, "d1", "t1", both).await;
    // Both events delivered: the transaction is in the log.
    assert_eq!(next(&mut live).await.unwrap().1, "t1#a");
    assert_eq!(next(&mut live).await.unwrap().1, "t1#drafts.a");
    let path = format!("{PAIR}&enableResume=true");
    let mut resumed = server
        .open_stream(HOST, &path, &[ADMIN, ("last-event-id", "t1#a")])
        .await;
    assert_eq!(next(&mut resumed).await.unwrap().0, "welcomeback");
    let (name, id, data) = next(&mut resumed).await.expect("the rest of t1");
    assert_eq!((name.as_str(), id.as_str()), ("mutation", "t1#drafts.a"));
    assert_eq!(data["transactionCurrentEvent"], 2);
}

/// SEC-6: an anonymous listener on a private dataset opens but receives
/// nothing; on a public one it receives root ids, never drafts.
#[sqlx::test]
async fn anonymous_listeners_see_only_what_they_may_read(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[]).await;
    let private = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "secret".parse().unwrap(),
    };
    dataset_in(&store, &private, AclMode::Private).await;
    let server = server(store).await;
    let mut secret = server
        .open_stream(HOST, "/v2025-02-19/data/listen/secret?query=*", &[])
        .await;
    let mut public = server
        .open_stream(HOST, "/v2025-02-19/data/listen/d1?query=*", &[])
        .await;
    assert_eq!(next(&mut secret).await.unwrap().0, "welcome");
    assert_eq!(next(&mut public).await.unwrap().0, "welcome");
    let docs = json!([
        {"create": {"_id": "drafts.a", "_type": "post"}},
        {"create": {"_id": "a", "_type": "post"}}
    ]);
    commit(&server, "secret", "s1", docs.clone()).await;
    commit(&server, "d1", "t1", docs).await;
    let (name, id, data) = next(&mut public).await.expect("the published document");
    assert_eq!((name.as_str(), id.as_str()), ("mutation", "t1#a"));
    assert_eq!(data["transactionTotalEvents"], 1, "drafts are not counted");
    assert!(next(&mut public).await.is_none(), "no draft event");
    assert!(next(&mut secret).await.is_none(), "no private event");
}

/// A resume id that names no event at all is the client's mistake: a
/// `validationError`, not a `reset` (that is for an id the log no longer
/// has).
#[sqlx::test]
async fn malformed_resume_id_is_a_validation_error(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let path = format!("{PAIR}&enableResume=true");
    let mut stream = server
        .open_stream(HOST, &path, &[ADMIN, ("last-event-id", "no-hash")])
        .await;
    let (name, _, data) = next(&mut stream).await.expect("a channelError");
    assert_eq!(name, "channelError");
    assert_eq!(data["error"]["type"], "validationError", "{data}");
    let description = data["error"]["description"].as_str().unwrap_or_default();
    assert!(
        description.starts_with("Invalid listener resume token: "),
        "{data}"
    );
}

async fn prune_through(raw: &sqlx::PgPool, dataset_id: i32, through: i64) {
    for sql in [
        "DELETE FROM txn_docs WHERE dataset_id = $1 AND seq <= $2",
        "DELETE FROM txn_seq WHERE dataset_id = $1 AND seq <= $2",
        "INSERT INTO history_retention (dataset_id, pruned_through_seq) VALUES ($1, $2)",
    ] {
        sqlx::query(sql)
            .bind(dataset_id)
            .bind(through)
            .execute(raw)
            .await
            .unwrap();
    }
}

/// When history retention prunes past a live tailer's cursor, `/data/listen`
/// and `/data/live` close cleanly without `disconnect` (never halting the
/// dataset), so reconnecting with the pruned `Last-Event-ID` immediately
/// receives `reset` / `restart` and continues streaming subsequent commits.
#[sqlx::test]
async fn retention_pruning_resets_live_sse_streams_without_halting(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = pool.clone().connect_lazy_with(connect.clone());
    let store = store(pool, &connect, &[]).await;
    let ds = store
        .dataset(&DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        })
        .await
        .unwrap();
    let server = server(store).await;
    let listen_path = "/v2025-02-19/data/listen/d1?query=*&enableResume=true";
    let live_path = "/v2025-02-19/data/live/events/d1";
    let mut listen = server.open_stream(HOST, listen_path, &[ADMIN]).await;
    let mut live = server.open_stream(HOST, live_path, &[ADMIN]).await;
    assert_eq!(next(&mut listen).await.unwrap().0, "welcome");
    assert_eq!(next(&mut live).await.unwrap().0, "welcome");

    let doc = |id| json!([{"create": {"_id": id, "_type": "post"}}]);
    commit(&server, "d1", "t1", doc("a")).await;
    let (name, listen_id, _) = next(&mut listen).await.expect("listen t1");
    assert_eq!((name.as_str(), listen_id.as_str()), ("mutation", "t1#a"));
    let (name, live_id, _) = next(&mut live).await.expect("live t1");
    assert_eq!(name, "message");

    prune_through(&raw, ds.id, 3).await;
    commit(&server, "d1", "t4", doc("d")).await;
    assert_eq!(named(&mut listen).await, None);
    assert_eq!(named(&mut live).await, None);

    let mut listen_again = server
        .open_stream(HOST, listen_path, &[ADMIN, ("last-event-id", &listen_id)])
        .await;
    assert_eq!(listen_again.status, http::StatusCode::OK);
    assert_eq!(next(&mut listen_again).await.unwrap().0, "reset");

    let mut live_again = server
        .open_stream(HOST, live_path, &[ADMIN, ("last-event-id", &live_id)])
        .await;
    assert_eq!(live_again.status, http::StatusCode::OK);
    assert_eq!(next(&mut live_again).await.unwrap().0, "restart");

    commit(&server, "d1", "t5", doc("e")).await;
    let (name, id, _) = next(&mut listen_again).await.expect("listen t5");
    assert_eq!((name.as_str(), id.as_str()), ("mutation", "t5#e"));
    assert_eq!(next(&mut live_again).await.expect("live t5").0, "message");
}
