//! The conditional-request matrix (RFC 9110 §13) over a file, an image
//! original and a render, and the rule that neither a range nor a
//! validator gets past private-asset access, and that the owner's
//! revalidations and ranges stay private. Asset responses carry an
//! `ETag` and no `Last-Modified`, so date conditions are ignored.
//! Unverified against the hosted CDN: fixtures `if-none-match-image` and
//! `range-file`.

use liberty_store::AssetAccess;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cdn::fixture::{Cdn, header, png, scope};
use crate::data::lake::ADMIN;

/// `{etag}` in a value is the representation's own `ETag`.
const ETAG: &str = "{etag}";
const PAST: &str = "Sat, 01 Jan 2000 00:00:00 GMT";
const FUTURE: &str = "Fri, 01 Jan 2100 00:00:00 GMT";

/// (request headers, status).
const CASES: &[(&[(&str, &str)], u16)] = &[
    (&[], 200),
    (&[("if-none-match", ETAG)], 304),
    (&[("if-none-match", "W/{etag}")], 304),
    (&[("if-none-match", "*")], 304),
    (&[("if-none-match", "\"stale\"")], 200),
    (&[("if-none-match", "\"stale\", {etag}")], 304),
    (&[("if-modified-since", PAST)], 200),
    (&[("if-modified-since", FUTURE)], 200),
    (
        &[
            ("if-none-match", "\"stale\""),
            ("if-modified-since", FUTURE),
        ],
        200,
    ),
    (&[("if-match", ETAG)], 200),
    (&[("if-match", "*")], 200),
    (&[("if-match", "W/{etag}")], 412),
    (&[("if-match", "\"stale\"")], 412),
    (&[("if-unmodified-since", PAST)], 200),
    (&[("if-match", "\"stale\""), ("if-none-match", ETAG)], 412),
    (&[("if-none-match", ETAG), ("range", "bytes=0-1")], 304),
    (&[("range", "bytes=0-1")], 206),
    (&[("range", "bytes=0-1"), ("if-range", ETAG)], 206),
    (&[("range", "bytes=0-1"), ("if-range", "\"stale\"")], 200),
    (&[("range", "bytes=0-1"), ("if-range", "W/{etag}")], 200),
    (&[("range", "bytes=0-1"), ("if-range", PAST)], 200),
];

#[sqlx::test]
async fn conditional_requests_follow_rfc_9110(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let file = cdn.file("d1", b"0123456789".to_vec()).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let paths = [
        format!("/files/p1/d1/{}", file.file),
        format!("/images/p1/d1/{}", image.file),
        format!("/images/p1/d1/{}?w=4", image.file),
    ];
    for path in &paths {
        let first = cdn.get(path, &[]).await;
        let etag = header(&first, "etag").unwrap().to_owned();
        for (headers, status) in CASES {
            let values: Vec<_> = headers
                .iter()
                .map(|(name, value)| (*name, value.replace(ETAG, &etag)))
                .collect();
            let sent: Vec<_> = values.iter().map(|(n, v)| (*n, v.as_str())).collect();
            let response = cdn.get(path, &sent).await;
            assert_eq!(response.status, *status, "{path} {sent:?}");
            match status {
                304 => {
                    assert!(response.body.is_empty(), "{path} {sent:?}");
                    assert_eq!(header(&response, "etag"), Some(etag.as_str()));
                }
                412 => assert_eq!(header(&response, "cache-control"), Some("no-store")),
                206 => assert_eq!(response.body.as_ref(), &first.body[..2]),
                _ => assert_eq!(response.body, first.body, "{path} {sent:?}"),
            }
            assert_eq!(header(&response, "x-content-type-options"), Some("nosniff"));
        }
    }
}

#[sqlx::test]
async fn validators_and_ranges_never_pass_private_access(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}", image.file);
    let catalog = cdn.store.catalog();
    catalog
        .set_asset_access(&scope("d1"), AssetAccess::Private)
        .await
        .unwrap();
    let owner = cdn.get(&path, &[ADMIN]).await;
    let etag = header(&owner, "etag").unwrap().to_owned();
    let reads = cdn.assets.counters().blob_reads;
    for sent in [
        [("if-none-match", etag.as_str())],
        [("if-match", etag.as_str())],
        [("range", "bytes=0-1")],
        [("if-range", etag.as_str())],
    ] {
        let response = cdn.get(&path, &sent).await;
        assert_eq!(response.status, 401, "{sent:?}");
    }
    assert_eq!(cdn.assets.counters().blob_reads, reads);
    // The owner's 304 and 206 stay private: a 304 updates a cached copy's
    // headers (RFC 9111 §4.3.4), so it must not make it shareable.
    for (sent, status) in [
        ([ADMIN, ("if-none-match", etag.as_str())], 304),
        ([ADMIN, ("range", "bytes=0-1")], 206),
    ] {
        let response = cdn.get(&path, &sent).await;
        assert_eq!(response.status, status, "{sent:?}");
        let cache = header(&response, "cache-control").unwrap();
        assert!(
            cache.contains("private") && !cache.contains("public"),
            "{cache}"
        );
    }
}
