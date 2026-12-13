//! The upload endpoint, `POST /v{version}/assets/{images,files}/{dataset}`
//! (M4 Task A12): the request `@sanity/client` sends, the `{document}`
//! answer for a new and a deduplicated upload, concurrent uploads, the
//! dedupe query, who may upload, the size limit while the body streams,
//! and a deleted asset leaving the CDN. Human review: authz and limits.

use std::sync::Arc;
use std::time::Duration;

use liberty_auth::TokenAuthenticator;
use liberty_core::{AclMode, AuthLimits, DatasetScope, Limits};
use liberty_testkit::TestResponse;
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use crate::cdn::fixture::{Cdn, Setup, png};
use crate::data::lake::{ADMIN, HOST, dataset_in, issue, store};

/// An image upload of `body` into `p1.d1` with `query` (`?…` or empty).
async fn upload(cdn: &Cdn, query: &str, headers: &[(&str, &str)], body: &[u8]) -> TestResponse {
    let path = format!("/v2021-06-07/assets/images/d1{query}");
    cdn.server.send("POST", HOST, &path, headers, body).await
}

/// The administrator's image upload of `body` as a PNG.
async fn admin_upload(cdn: &Cdn, query: &str, body: &[u8]) -> TestResponse {
    let headers = [ADMIN, ("content-type", "image/png")];
    upload(cdn, query, &headers, body).await
}

/// The CDN over a fresh database whose tokens are the store's token table.
async fn token_cdn(pool: PgPoolOptions, connect: &PgConnectOptions) -> Cdn {
    let store = store(pool, connect, &[]).await;
    let auth = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let setup = Setup {
        auth: Arc::new(auth),
        ..Setup::default()
    };
    Cdn::with(store, setup).await
}

/// `GROQ` `query` over `p1.d1` as the administrator: its `result`.
async fn query(cdn: &Cdn, query: &str) -> Value {
    let path = format!("/v2021-06-07/data/query/d1?{query}");
    let response = cdn.server.request("GET", HOST, &path, &[ADMIN]).await;
    assert_eq!(response.status, 200, "{:?}", response.body);
    response.json()["result"].clone()
}

#[sqlx::test]
async fn upload_shape_of_sanity_client_is_accepted(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    // `client.assets.upload('image', buffer, {filename, extract})`.
    let query = "?meta=lqip&meta=palette&filename=capybara.png";
    let response = admin_upload(&cdn, query, &png(8, 6)).await;
    assert_eq!(response.status, 200, "{:?}", response.body);
    let document = &response.json()["document"];
    assert_eq!(document["_type"], "sanity.imageAsset");
    assert_eq!(document["originalFilename"], "capybara.png");
    assert_eq!(document["mimeType"], "image/png");
    let id = document["_id"].as_str().unwrap();
    assert!(id.starts_with("image-") && id.ends_with("-8x6-png"), "{id}");
    assert!(document["_rev"].is_string(), "{document}");
    assert!(document["_createdAt"].is_string(), "{document}");
    assert!(document["metadata"]["lqip"].is_string(), "{document}");
    assert!(document["metadata"]["palette"].is_object(), "{document}");
}

#[sqlx::test]
async fn upload_returns_document_envelope(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let bytes = png(8, 6);
    let first = admin_upload(&cdn, "?label=first", &bytes).await;
    assert_eq!(first.status, 200, "{:?}", first.body);
    let first = first.json();
    assert_eq!(
        first.as_object().unwrap().len(),
        1,
        "only `document`: {first}"
    );
    // The same bytes again: the stored document, unchanged (Q8).
    let again = admin_upload(&cdn, "?label=second", &bytes).await;
    assert_eq!(again.status, 200, "{:?}", again.body);
    let again = again.json();
    assert_eq!(again["document"]["_id"], first["document"]["_id"]);
    assert_eq!(again["document"]["_rev"], first["document"]["_rev"]);
    assert_eq!(again["document"]["label"], "first");
}

#[sqlx::test]
async fn concurrent_identical_uploads_yield_one_document(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    let bytes = png(16, 9);
    let uploads = (0..4).map(|_| admin_upload(&cdn, "", &bytes));
    let responses = futures_util::future::join_all(uploads).await;
    let ids: Vec<Value> = responses
        .iter()
        .map(|response| {
            assert_eq!(response.status, 200, "{:?}", response.body);
            response.json()["document"]["_id"].clone()
        })
        .collect();
    assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
    let count = query(
        &cdn,
        "query=count(*%5B_type%3D%3D%22sanity.imageAsset%22%5D)",
    )
    .await;
    assert_eq!(count, 1);
}

#[sqlx::test]
async fn dedupe_query_finds_uploaded_asset(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let uploaded = admin_upload(&cdn, "", &png(8, 6)).await.json();
    let hash = uploaded["document"]["sha1hash"].as_str().unwrap();
    // `*[_type == "sanity.imageAsset" && sha1hash == $hash][0]`.
    let groq = "query=*%5B_type%20%3D%3D%20%22sanity.imageAsset%22%20%26%26%20sha1hash%20%3D%3D%20%24hash%5D%5B0%5D";
    let found = query(&cdn, &format!("{groq}&%24hash=%22{hash}%22")).await;
    assert_eq!(found["_id"], uploaded["document"]["_id"]);
}

#[sqlx::test]
async fn anonymous_upload_is_401(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let response = upload(&cdn, "", &[("content-type", "image/png")], &png(8, 6)).await;
    assert_eq!(response.status, 401, "{:?}", response.body);
}

#[sqlx::test]
async fn viewer_upload_is_403_insufficient_permissions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = token_cdn(pool, &connect).await;
    let token = format!("Bearer {}", issue(&cdn.store, "p1", "viewer").await);
    let headers = [("authorization", token.as_str())];
    let response = upload(&cdn, "", &headers, &png(8, 6)).await;
    assert_eq!(response.status, 403, "{:?}", response.body);
    assert_eq!(
        response.json()["error"]["type"],
        "insufficientPermissionsError"
    );
    let editor = format!("Bearer {}", issue(&cdn.store, "p1", "editor").await);
    let headers = [("authorization", editor.as_str())];
    assert_eq!(upload(&cdn, "", &headers, &png(8, 6)).await.status, 200);
}

#[sqlx::test]
async fn other_project_token_is_401(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = token_cdn(pool, &connect).await;
    let p2 = DatasetScope {
        project: "p2".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    dataset_in(&cdn.store, &p2, AclMode::Public).await;
    let token = format!("Bearer {}", issue(&cdn.store, "p2", "administrator").await);
    let headers = [("authorization", token.as_str())];
    let response = upload(&cdn, "", &headers, &png(8, 6)).await;
    assert_eq!(response.status, 401, "{:?}", response.body);
}

#[sqlx::test]
async fn body_over_limit_is_413_before_full_read(pool: PgPoolOptions, connect: PgConnectOptions) {
    let mut limits = Limits::DEFAULT;
    limits.assets.max_image_upload_bytes = 1024;
    let setup = Setup {
        limits,
        ..Setup::default()
    };
    let cdn = Cdn::with(store(pool, &connect, &[]).await, setup).await;
    // A 100 MiB body is announced, 8 KiB of it sent: the answer comes
    // without the rest.
    let mut socket = TcpStream::connect(cdn.server.addr()).await.unwrap();
    let head = format!(
        "POST /v1/assets/images/d1 HTTP/1.1\r\nhost: {HOST}\r\nauthorization: {}\r\n\
         content-type: image/png\r\ncontent-length: {}\r\n\r\n",
        ADMIN.1,
        100 << 20
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.write_all(&[0_u8; 8 << 10]).await.unwrap();
    let mut answer = [0_u8; 12];
    let read = tokio::time::timeout(Duration::from_secs(10), socket.read_exact(&mut answer));
    read.await.expect("answered before the body ends").unwrap();
    assert_eq!(&answer, b"HTTP/1.1 413");
}

#[sqlx::test]
async fn delete_asset_document_then_cdn_404(pool: PgPoolOptions, connect: PgConnectOptions) {
    let mut limits = Limits::DEFAULT;
    limits.assets.asset_index_ttl = Duration::from_millis(300);
    let setup = Setup {
        limits,
        ..Setup::default()
    };
    let cdn = Cdn::with(store(pool, &connect, &[]).await, setup).await;
    let document = admin_upload(&cdn, "", &png(8, 6)).await.json()["document"].clone();
    let path = format!("/{}", document["path"].as_str().unwrap());
    assert_eq!(cdn.get(&path, &[]).await.status, 200);
    let delete = format!(
        r#"{{"mutations":[{{"delete":{{"id":{}}}}}]}}"#,
        document["_id"]
    );
    let headers = [ADMIN, ("content-type", "application/json")];
    let mutate = "/v2021-06-07/data/mutate/d1";
    let deleted = cdn
        .server
        .send("POST", HOST, mutate, &headers, delete)
        .await;
    assert_eq!(deleted.status, 200, "{:?}", deleted.body);
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert_eq!(cdn.get(&path, &[]).await.status, 404);
}

#[sqlx::test]
async fn http_upload_ignores_provenance_shape(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    // Query parameters attempting to smuggle provenance, expected id, timestamps,
    // altText or metadata must never reach `UploadRequest::provenance`.
    let query = concat!(
        "?provenance=1",
        "&expected=image-0000000000000000000000000000000000000000-1x1-jpg",
        "&expectedId=image-0000000000000000000000000000000000000000-1x1-jpg",
        "&_createdAt=2020-01-01T00:00:00Z",
        "&_updatedAt=2020-01-01T00:00:00Z",
        "&altText=spoofed",
        "&metadata=%7B%22lqip%22%3A%22spoofed%22%7D",
    );
    let img_headers = [
        ADMIN,
        ("content-type", "image/png"),
        ("x-sanity-provenance", "1"),
        ("x-liberty-provenance", "1"),
        (
            "x-expected-asset-id",
            "image-0000000000000000000000000000000000000000-1x1-jpg",
        ),
    ];
    let response = upload(&cdn, query, &img_headers, &png(8, 6)).await;
    assert_eq!(response.status, 200, "{:?}", response.body);
    let document = &response.json()["document"];
    assert_ne!(document["_createdAt"], "2020-01-01T00:00:00Z");
    assert_ne!(document["_updatedAt"], "2020-01-01T00:00:00Z");
    assert!(document.get("altText").is_none());
    assert_ne!(document["metadata"]["lqip"], "spoofed");
    assert!(document["metadata"]["palette"].is_object());

    // File upload ignores the same provenance query parameters and headers too.
    let file_path = format!("/v2021-06-07/assets/files/d1{query}");
    let headers = [
        ADMIN,
        ("content-type", "text/plain"),
        ("x-sanity-provenance", "1"),
        ("x-liberty-provenance", "1"),
    ];
    let file_res = cdn
        .server
        .send(
            "POST",
            HOST,
            &file_path,
            &headers,
            b"hello world".as_slice(),
        )
        .await;
    assert_eq!(file_res.status, 200, "{:?}", file_res.body);
    let file_doc = &file_res.json()["document"];
    assert_ne!(file_doc["_createdAt"], "2020-01-01T00:00:00Z");
    assert!(file_doc.get("altText").is_none());
}
