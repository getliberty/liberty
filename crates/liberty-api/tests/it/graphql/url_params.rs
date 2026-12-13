//! GraphQL URL query parameter handling and version-gated default perspective,
//! pinned against `conformance/fixtures/oracle/graphql-url-params.json`.

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{BLOG_DOCS, deploy_blog, graphql_post, send_json};
use crate::data::lake;

/// Pins GraphQL URL parameter handling and version-dependent default
/// perspective against `conformance/fixtures/oracle/graphql-url-params.json`.
#[sqlx::test]
async fn graphql_url_params_and_default_perspective_match_oracle(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, BLOG_DOCS).await;
    let server = super::fixture::server(store).await;
    deploy_blog(&server, "d1", "default", "admin-token", false).await;

    let query = "{ allPost(sort: [{ _id: ASC }]) { _id title } }";
    let encoded_q =
        "%7B%20allPost(sort%3A%20%5B%7B%20_id%3A%20ASC%20%7D%5D)%20%7B%20_id%20title%20%7D%20%7D";
    let encoded_id_only =
        "%7B%20allPost(sort%3A%20%5B%7B%20_id%3A%20ASC%20%7D%5D)%20%7B%20_id%20%7D%20%7D";
    let raw_posts = json!([
        {"_id": "drafts.post-1", "title": "First Post (Draft)"},
        {"_id": "post-1", "title": "First Post"},
        {"_id": "post-2", "title": "Second Post"},
    ]);
    let published_posts = json!([
        {"_id": "post-1", "title": "First Post"},
        {"_id": "post-2", "title": "Second Post"},
    ]);

    // 1. Default perspective depends on API version (`Policy::PublishedPerspectiveDefault`):
    //    v2023-08-01 defaults to `raw` (drafts + published); v2025-02-19 defaults to `published`.
    let get_old = send_json(
        &server,
        "GET",
        &format!("/v2023-08-01/graphql/d1/default?query={encoded_q}"),
        Some("admin-token"),
        None,
    )
    .await;
    assert_eq!(get_old.status, StatusCode::OK, "{:?}", get_old.body);
    assert_eq!(get_old.json()["data"]["allPost"], raw_posts);

    let (status, post_old) = graphql_post(
        &server,
        "/v2023-08-01/graphql/d1/default",
        Some("admin-token"),
        query,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{post_old}");
    assert_eq!(post_old["data"]["allPost"], raw_posts);

    let get_new = send_json(
        &server,
        "GET",
        &format!("/v2025-02-19/graphql/d1/default?query={encoded_q}"),
        Some("admin-token"),
        None,
    )
    .await;
    assert_eq!(get_new.status, StatusCode::OK, "{:?}", get_new.body);
    assert_eq!(get_new.json()["data"]["allPost"], published_posts);

    let (status, post_new) = graphql_post(
        &server,
        "/v2025-02-19/graphql/d1/default",
        Some("admin-token"),
        query,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{post_new}");
    assert_eq!(post_new["data"]["allPost"], published_posts);

    // 2. Unknown URL query parameters are ignored on both GET and POST (200),
    //    while repeated `query` and repeated `perspective` still return 400.
    let get_unknown = send_json(
        &server,
        "GET",
        &format!("/v2023-08-01/graphql/d1/default?query={encoded_id_only}&unknownParam=1"),
        Some("admin-token"),
        None,
    )
    .await;
    assert_eq!(get_unknown.status, StatusCode::OK, "{:?}", get_unknown.body);
    assert_eq!(
        get_unknown.json()["data"]["allPost"],
        json!([{"_id": "drafts.post-1"}, {"_id": "post-1"}, {"_id": "post-2"}])
    );

    let (status, post_unknown) = graphql_post(
        &server,
        "/v2023-08-01/graphql/d1/default?unknownParam=1",
        Some("admin-token"),
        query,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{post_unknown}");
    assert_eq!(post_unknown["data"]["allPost"], raw_posts);

    let get_dup_perspective = send_json(
        &server,
        "GET",
        &format!(
            "/v2023-08-01/graphql/d1/default?query={encoded_q}&perspective=published&perspective=drafts"
        ),
        Some("admin-token"),
        None,
    )
    .await;
    assert_eq!(get_dup_perspective.status, StatusCode::BAD_REQUEST);

    let (status, _) = graphql_post(
        &server,
        "/v2023-08-01/graphql/d1/default?perspective=published&perspective=drafts",
        Some("admin-token"),
        query,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = graphql_post(
        &server,
        &format!("/v2023-08-01/graphql/d1/default?query={encoded_id_only}&query={encoded_q}"),
        Some("admin-token"),
        query,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 3. POST with `?query=` in URL and JSON body `{"query": "..."}` returns 200
    //    and gives URL `?query=` precedence over the JSON body `query`.
    let (status, url_wins) = graphql_post(
        &server,
        &format!("/v2023-08-01/graphql/d1/default?query={encoded_id_only}"),
        Some("admin-token"),
        query,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{url_wins}");
    assert_eq!(
        url_wins,
        json!({
            "data": {
                "allPost": [
                    {"_id": "drafts.post-1"},
                    {"_id": "post-1"},
                    {"_id": "post-2"}
                ]
            }
        })
    );

    // POST with `?query=` in URL and empty body also succeeds.
    let empty_post = send_json(
        &server,
        "POST",
        &format!("/v2025-02-19/graphql/d1/default?query={encoded_id_only}"),
        Some("admin-token"),
        None,
    )
    .await;
    assert_eq!(empty_post.status, StatusCode::OK, "{:?}", empty_post.body);
    assert_eq!(
        empty_post.json(),
        json!({"data": {"allPost": [{"_id": "post-1"}, {"_id": "post-2"}]}})
    );
}
