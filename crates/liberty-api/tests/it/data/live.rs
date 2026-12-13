//! Live events (`/data/live/events/{dataset}`, and by path
//! `/projects/{project}/datasets/{dataset}/live/events`): the opening
//! `welcome`, refusals on the stream, and the credentials drafts need; by
//! path, the same refusals as by host.

use std::sync::Arc;

use http::StatusCode;
use liberty_core::{AclMode, DatasetScope};
use liberty_testkit::TestServer;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::lake::{
    ADMIN, GLOBAL_HOST, HOST, P1_ADMIN, TestTokens, dataset_in, server, server_with, store,
};
use super::listen::{WAIT, parse};
use super::listen_events::{commit, next};

#[sqlx::test]
async fn live_events_sends_welcome(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let mut stream = server
        .open_stream(HOST, "/vX/data/live/events/d1?tag=t", &[])
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    assert_eq!(
        parse(&stream.next_event(WAIT).await.unwrap()),
        ("welcome".to_owned(), json!({}))
    );
    assert!(stream.next_event(WAIT).await.unwrap().starts_with(':'));
}

#[sqlx::test]
async fn live_events_refusals_match_listen(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    for (case, path) in [
        ("missing_dataset", "/vX/data/live/events/nope"),
        ("unknown_parameter", "/vX/data/live/events/d1?query=*"),
        ("bad_wait_for", "/vX/data/live/events/d1?waitFor=now"),
    ] {
        let mut stream = server.open_stream(HOST, path, &[]).await;
        assert_eq!(stream.status, StatusCode::OK, "{case}");
        let (name, data) = parse(&stream.next_event(WAIT).await.unwrap());
        assert_eq!(name, "channelError", "{case}");
        insta::assert_json_snapshot!(format!("live_refused_{case}"), data);
        assert_eq!(
            stream.next_event(WAIT).await,
            None,
            "{case}: the stream ends"
        );
    }
}

#[sqlx::test]
async fn live_events_drafts_need_credentials(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let path = "/vX/data/live/events/d1?includeDrafts=true";
    let anonymous = server.get(HOST, path).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    insta::assert_json_snapshot!(anonymous.json());
    let mut admin = server.open_stream(HOST, path, &[ADMIN]).await;
    assert_eq!(admin.status, StatusCode::OK);
    assert_eq!(parse(&admin.next_event(WAIT).await.unwrap()).0, "welcome");
}

/// A client configured with a `dataset` resource addresses live events by
/// path, on any host (`@sanity/client` `src/data/live.ts`): the same endpoint.
#[sqlx::test]
async fn live_events_by_project_path(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let path = "/vX/projects/p1/datasets/d1/live/events?includeDrafts=true&tag=t";
    for host in [GLOBAL_HOST, HOST] {
        let mut stream = server.open_stream(host, path, &[ADMIN]).await;
        assert_eq!(stream.status, StatusCode::OK, "{host}");
        assert_eq!(parse(&stream.next_event(WAIT).await.unwrap()).0, "welcome");
    }
    let foreign = server.get("p2.localhost", path).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
}

/// Security: by path on the global host, live events refuse what the
/// project host refuses: drafts without credentials, and a token of p1
/// for a dataset of p2.
#[sqlx::test]
async fn live_events_by_project_path_refuse_as_the_project_host(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[]).await;
    let p2 = DatasetScope {
        project: "p2".parse().unwrap(),
        dataset: "d2".parse().unwrap(),
    };
    dataset_in(&store, &p2, AclMode::Private).await;
    let server = server_with(store, |state| state.auth(Arc::new(TestTokens(&[P1_ADMIN])))).await;
    let drafts = [
        (HOST, "/vX/data/live/events/d1?includeDrafts=true"),
        (
            GLOBAL_HOST,
            "/vX/projects/p1/datasets/d1/live/events?includeDrafts=true",
        ),
    ];
    assert_eq!(
        refusal(&server, drafts[0], &[]).await,
        refusal(&server, drafts[1], &[]).await
    );
    let foreign = [
        ("p2.localhost", "/vX/data/live/events/d2"),
        (GLOBAL_HOST, "/vX/projects/p2/datasets/d2/live/events"),
    ];
    assert_eq!(
        refusal(&server, foreign[0], &[ADMIN]).await,
        refusal(&server, foreign[1], &[ADMIN]).await
    );
}

/// The 401 body of a live request at `(host, path)`. Its head is read as a
/// stream first, so a request served by mistake fails here, not by timing out.
async fn refusal(
    server: &TestServer,
    (host, path): (&str, &str),
    headers: &[(&str, &str)],
) -> serde_json::Value {
    let head = server.open_stream(host, path, headers).await;
    assert_eq!(head.status, StatusCode::UNAUTHORIZED, "{host}{path}");
    server.request("GET", host, path, headers).await.json()
}

const LIVE: &str = "/vX/data/live/events/d1";

async fn query_tags(server: &TestServer, perspective: &str) -> Vec<String> {
    let path = format!("/vX/data/query/d1?query=*&perspective={perspective}");
    let response = server.request("GET", HOST, &path, &[ADMIN]).await;
    assert_eq!(response.status, StatusCode::OK);
    serde_json::from_value(response.json()["syncTags"].clone()).unwrap()
}

async fn message(stream: &mut liberty_testkit::TestStream, tags: &[String]) -> String {
    let (kind, id, data) = next(stream).await.expect("tag invalidation after commit");
    assert_eq!(kind, "message");
    assert_ne!(id, "");
    assert_eq!(data, json!({"tags": tags}));
    id
}

#[sqlx::test]
async fn live_invalidates_query_tags_only_for_visible_changes(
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
    let published = query_tags(&server, "published").await;
    let drafts = query_tags(&server, "drafts").await;
    assert!(drafts.starts_with(&published));
    assert_eq!(query_tags(&server, "raw").await, published);
    let mut public = server.open_stream(HOST, LIVE, &[]).await;
    let mut editor = server.open_stream(HOST, LIVE, &[ADMIN]).await;
    let mut preview = server
        .open_stream(
            GLOBAL_HOST,
            "/vX/projects/p1/datasets/d1/live/events?includeDrafts=true",
            &[ADMIN],
        )
        .await;
    let mut denied = server
        .open_stream(HOST, "/vX/data/live/events/secret", &[])
        .await;
    for stream in [&mut public, &mut editor, &mut preview, &mut denied] {
        assert_eq!(next(stream).await.unwrap().0, "welcome");
    }
    let post = json!([{"create":{"_id":"a", "_type":"post"}}]);
    commit(&server, "secret", "private", post.clone()).await;
    commit(
        &server,
        "d1",
        "draft",
        json!([{"create":{"_id":"drafts.a","_type":"post"}}]),
    )
    .await;
    message(&mut preview, &drafts).await;
    commit(&server, "d1", "publish", post).await;
    for stream in [&mut public, &mut editor, &mut preview] {
        message(stream, &published).await;
    }
    assert!(
        next(&mut denied).await.is_none(),
        "private changes are hidden"
    );
}

#[sqlx::test]
async fn live_resumes_after_the_last_message_or_restarts_if_unavailable(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let tags = query_tags(&server, "published").await;
    let mut first = server.open_stream(HOST, LIVE, &[]).await;
    let (kind, welcome_id, _) = next(&mut first).await.unwrap();
    assert_eq!(kind, "welcome");
    assert_ne!(welcome_id, "");
    commit(
        &server,
        "d1",
        "t1",
        json!([{"create":{"_id":"a","_type":"post"}}]),
    )
    .await;
    let last = message(&mut first, &tags).await;
    drop(first);
    commit(&server, "d1", "t2", json!([{"delete":{"id":"a"}}])).await;
    let mut resumed = server
        .open_stream(HOST, LIVE, &[("last-event-id", &last)])
        .await;
    assert_ne!(message(&mut resumed, &tags).await, last);
    let mut lost = server
        .open_stream(HOST, LIVE, &[("last-event-id", "unavailable")])
        .await;
    let (kind, id, data) = next(&mut lost).await.unwrap();
    assert_eq!(kind, "restart");
    assert_ne!(id, "");
    assert_eq!(data, json!({}));
    commit(
        &server,
        "d1",
        "t3",
        json!([{"create":{"_id":"b","_type":"post"}}]),
    )
    .await;
    message(&mut lost, &tags).await;
}
