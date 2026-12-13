//! Edge-safe CDN caching headers on `GET|POST /data/query`:
//! public anonymous `published` `GET`/`HEAD` queries carry shared edge caching
//! headers (`s-maxage`, `stale-while-revalidate`, `Vary`, `Cache-Tag`,
//! `Surrogate-Key`); authenticated, credentialed, private-dataset,
//! non-published, `POST`, `cacheMode=noStale`, and `explain` responses always
//! emit `Cache-Control: private, no-store` with no tag headers.

use std::collections::BTreeSet;

use http::StatusCode;
use liberty_core::{AclMode, DatasetScope};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{ADMIN, GLOBAL_HOST, HOST, dataset_in, server, store};
use crate::data::query::{JSON, sync_tags};

const PUBLIC_CACHE_CONTROL: &str = "public, max-age=0, s-maxage=60, stale-while-revalidate=3600";
const PUBLIC_VARY: &str = "Accept-Encoding, Authorization, Cookie";
const PRIVATE_CACHE_CONTROL: &str = "private, no-store";
const PRIVATE_VARY: &str = "Authorization, Cookie";

fn header<'a>(response: &'a liberty_testkit::TestResponse, name: &str) -> Option<&'a str> {
    response.headers.get(name).and_then(|v| v.to_str().ok())
}

fn assert_vary_tokens(response: &liberty_testkit::TestResponse, required: &[&str], label: &str) {
    let mut seen = BTreeSet::new();
    for value in response.headers.get_all("vary") {
        let text = value.to_str().expect("Vary header is UTF-8");
        for token in text
            .split(',')
            .map(str::trim)
            .filter(|token| !token.is_empty())
        {
            let lower = token.to_ascii_lowercase();
            assert!(
                seen.insert(lower.clone()),
                "{label}: duplicate Vary token {lower:?} across Vary headers"
            );
        }
    }
    for expected in required {
        assert!(
            seen.contains(*expected),
            "{label}: missing Vary token {expected:?} in {seen:?}"
        );
    }
}

fn assert_private_no_store(response: &liberty_testkit::TestResponse, label: &str) {
    assert_eq!(response.status, StatusCode::OK, "{label}");
    assert_eq!(
        header(response, "cache-control"),
        Some(PRIVATE_CACHE_CONTROL),
        "{label}"
    );
    assert_eq!(header(response, "vary"), Some(PRIVATE_VARY), "{label}");
    assert_vary_tokens(response, &["origin", "authorization", "cookie"], label);
    assert_eq!(header(response, "cache-tag"), None, "{label}");
    assert_eq!(header(response, "surrogate-key"), None, "{label}");
}

#[sqlx::test]
async fn public_anonymous_published_get_emits_edge_cache_headers_and_tags(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [r#"{"_id":"a","_type":"post","title":"Hello"}"#];
    let server = server(store(pool, &connect, &docs).await).await;

    let response = server
        .get(
            HOST,
            "/v2025-02-19/data/query/d1?query=*%5B_type%3D%3D%22post%22%5D&perspective=published",
        )
        .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        header(&response, "cache-control"),
        Some(PUBLIC_CACHE_CONTROL)
    );
    assert_eq!(header(&response, "vary"), Some(PUBLIC_VARY));
    assert_vary_tokens(
        &response,
        &["origin", "accept-encoding", "authorization", "cookie"],
        "public GET",
    );

    let cache_tag = header(&response, "cache-tag").expect("Cache-Tag header");
    let surrogate_key = header(&response, "surrogate-key").expect("Surrogate-Key header");
    let (_, tags) = sync_tags::without_tags(response.json());
    assert!(!tags.is_empty(), "expected non-empty syncTags");
    assert_eq!(cache_tag, tags.join(","));
    assert_eq!(surrogate_key, tags.join(" "));

    // Default perspective on v2025-02-19 is `published`, so omitting `perspective` is also cacheable.
    let implicit_published = server
        .get(HOST, "/v2025-02-19/data/query/d1?query=1%2B1")
        .await;
    assert_eq!(implicit_published.status, StatusCode::OK);
    assert_eq!(
        header(&implicit_published, "cache-control"),
        Some(PUBLIC_CACHE_CONTROL)
    );
    assert_eq!(header(&implicit_published, "vary"), Some(PUBLIC_VARY));
    assert_eq!(header(&implicit_published, "cache-tag"), Some(cache_tag));
    assert_eq!(
        header(&implicit_published, "surrogate-key"),
        Some(surrogate_key)
    );
}

#[sqlx::test]
async fn authenticated_and_cookie_requests_are_never_edge_cached(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let path = "/v2025-02-19/data/query/d1?query=1%2B1&perspective=published";

    let authed = server.request("GET", HOST, path, &[ADMIN]).await;
    assert_private_no_store(&authed, "authenticated GET on public dataset");

    let with_cookie = server
        .request("GET", HOST, path, &[("cookie", "sanitySession=secret")])
        .await;
    assert_private_no_store(&with_cookie, "GET with Cookie header on public dataset");
}

#[sqlx::test]
async fn non_published_post_nostale_explain_and_private_dataset_are_never_edge_cached(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = store(pool, &connect, &[r#"{"_id":"a","_type":"post"}"#]).await;
    let private_scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "priv".parse().unwrap(),
    };
    dataset_in(&db, &private_scope, AclMode::Private).await;
    let server = server(db).await;

    let raw = server
        .get(
            HOST,
            "/v2025-02-19/data/query/d1?query=1%2B1&perspective=raw",
        )
        .await;
    assert_private_no_store(&raw, "perspective=raw");

    let preview_drafts = server
        .get(
            HOST,
            "/v2025-02-19/data/query/d1?query=1%2B1&perspective=previewDrafts",
        )
        .await;
    assert_private_no_store(&preview_drafts, "perspective=previewDrafts");

    let release_stack = server
        .get(
            HOST,
            "/v2025-02-19/data/query/d1?query=1%2B1&perspective=rA%2Cdrafts",
        )
        .await;
    assert_private_no_store(&release_stack, "release stack perspective");

    let post = server
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/query/d1?perspective=published",
            &[JSON],
            r#"{"query": "1+1"}"#,
        )
        .await;
    assert_private_no_store(&post, "POST /data/query");

    let no_stale = server
        .get(
            HOST,
            "/v2025-02-19/data/query/d1?query=1%2B1&perspective=published&cacheMode=noStale",
        )
        .await;
    assert_private_no_store(&no_stale, "cacheMode=noStale");

    let explain = server
        .get(
            HOST,
            "/v2025-02-19/data/query/d1?query=1%2B1&perspective=published&explain=true",
        )
        .await;
    assert_private_no_store(&explain, "explain=true");

    let private_ds_anon = server
        .get(
            HOST,
            "/v2025-02-19/data/query/priv?query=1%2B1&perspective=published",
        )
        .await;
    assert_private_no_store(&private_ds_anon, "private dataset anonymous");

    let private_ds_admin = server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/data/query/priv?query=1%2B1&perspective=published",
            &[ADMIN],
        )
        .await;
    assert_private_no_store(&private_ds_admin, "private dataset authenticated");

    let legacy_api_version = server
        .get(HOST, "/v2021-10-21/data/query/d1?query=1%2B1")
        .await;
    assert_private_no_store(
        &legacy_api_version,
        "pre-2025-02-19 API version defaults to raw perspective",
    );
}

#[sqlx::test]
async fn global_host_project_header_and_origin_requests_are_never_edge_cached(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[r#"{"_id":"a","_type":"post"}"#]).await).await;
    let path = "/v2025-02-19/data/query/d1?query=1%2B1&perspective=published";

    let global_with_project_header = server
        .request("GET", GLOBAL_HOST, path, &[("x-sanity-project-id", "p1")])
        .await;
    assert_private_no_store(
        &global_with_project_header,
        "anonymous GET on global host with X-Sanity-Project-ID",
    );

    let project_host_with_header = server
        .request("GET", HOST, path, &[("x-sanity-project-id", "p1")])
        .await;
    assert_private_no_store(
        &project_host_with_header,
        "anonymous GET on project host with X-Sanity-Project-ID",
    );

    let cors_origin = server
        .request(
            "GET",
            HOST,
            path,
            &[("origin", "https://studio.example.com")],
        )
        .await;
    assert_private_no_store(
        &cors_origin,
        "anonymous GET with Origin header must fail closed",
    );
}
