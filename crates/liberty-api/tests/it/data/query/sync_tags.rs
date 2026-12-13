//! `syncTags` on query answers (fixture `sync-tags`).

use http::StatusCode;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{HOST, server, store};

/// The body without `syncTags`, and the tags (empty when the key is absent).
pub(super) fn without_tags(mut body: serde_json::Value) -> (serde_json::Value, Vec<String>) {
    let tags = body.as_object_mut().unwrap().remove("syncTags");
    let tags = tags.map_or_else(Vec::new, |tags| {
        serde_json::from_value(tags).expect("syncTags is a string array")
    });
    (body, tags)
}

/// Fixture `sync-tags`: no `syncTags` at v1; from v2021-03-25 at least one,
/// also for a query that reads no document; `drafts` adds a second.
#[sqlx::test]
async fn sync_tags_by_api_version(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let tags = |path: &'static str| {
        let server = &server;
        async move {
            let response = server.get(HOST, path).await;
            assert_eq!(response.status, StatusCode::OK, "{path}");
            without_tags(response.json()).1
        }
    };
    assert_eq!(
        tags("/v1/data/query/d1?query=1%2B1").await,
        Vec::<String>::new()
    );
    let plain = tags("/v2021-03-25/data/query/d1?query=1%2B1").await;
    assert_eq!(plain.len(), 1);
    assert!(plain[0].starts_with("s1:"), "{plain:?}");
    let drafts = tags("/vX/data/query/d1?query=1%2B1&perspective=drafts").await;
    assert_eq!(drafts.len(), 2);
    assert_eq!(drafts[0], plain[0], "the dataset-wide tag is stable");
    let raw = server
        .get(HOST, "/v2021-03-25/data/query/d1?query=1%2B1")
        .await;
    assert_eq!(without_tags(raw.json()).1, plain, "stable across requests");
}
