//! The file CDN routes (`/files/{project}/{dataset}/{file}`): ranges,
//! revalidation and the response headers every asset carries.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::Cdn;

const TEXT: &[u8] = b"hello, asset world";

#[sqlx::test]
async fn range_on_file_is_206(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let file = cdn.file("d1", TEXT.to_vec()).await;
    let path = format!("/files/p1/d1/{}", file.file);

    let whole = cdn.get(&path, &[]).await;
    assert_eq!(whole.status, 200);
    assert_eq!(whole.body.as_ref(), TEXT);
    assert_eq!(whole.headers["content-type"], "text/plain");
    assert_eq!(whole.headers["accept-ranges"], "bytes");

    let part = cdn.get(&path, &[("range", "bytes=0-4")]).await;
    assert_eq!(part.status, 206);
    assert_eq!(part.body.as_ref(), b"hello");
    assert_eq!(
        part.headers["content-range"],
        format!("bytes 0-4/{}", TEXT.len()).as_str()
    );

    let outside = cdn.get(&path, &[("range", "bytes=500-600")]).await;
    assert_eq!(outside.status, 416);
}

#[sqlx::test]
async fn if_none_match_is_304(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let file = cdn.file("d1", TEXT.to_vec()).await;
    let path = format!("/files/p1/d1/{}", file.file);
    let first = cdn.get(&path, &[]).await;
    let etag = first.headers["etag"].to_str().unwrap().to_owned();

    let again = cdn.get(&path, &[("if-none-match", etag.as_str())]).await;
    assert_eq!(again.status, 304);
    assert!(again.body.is_empty());
    assert_eq!(again.headers["etag"], etag.as_str());

    let changed = cdn.get(&path, &[("if-match", "\"another\"")]).await;
    assert_eq!(changed.status, 412, "a failed If-Match");
}

#[sqlx::test]
async fn every_asset_response_is_readable_by_any_origin(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    let file = cdn.file("d1", TEXT.to_vec()).await;
    let path = format!("/files/p1/d1/{}?dl=notes.txt", file.file);
    let response = cdn
        .get(&path, &[("origin", "https://elsewhere.example")])
        .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.headers["access-control-allow-origin"], "*");
    assert_eq!(response.headers["x-content-type-options"], "nosniff");
    let disposition = response.headers["content-disposition"].to_str().unwrap();
    assert!(disposition.starts_with("attachment"), "{disposition}");
}

#[sqlx::test]
async fn without_blob_storage_the_routes_are_501(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server =
        crate::data::lake::server(crate::data::lake::store(pool, &connect, &[]).await).await;
    let path = format!("/files/p1/d1/{}.txt", "ab".repeat(20));
    assert_eq!(server.get(crate::data::lake::HOST, &path).await.status, 501);
}
