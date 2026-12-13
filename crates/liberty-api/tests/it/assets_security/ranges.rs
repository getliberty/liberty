//! Range abuse: a header of a thousand specs costs one scan and one read,
//! and never builds a `multipart/byteranges` body (no amplification).
//! Several ranges are a 200 with the whole body; whether the hosted CDN
//! answers them with multipart is unverified: fixture `range-file`.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cdn::fixture::{Cdn, header, png};

/// `spec` repeated `times`, comma-separated, as a `Range` value.
fn ranges(spec: &str, times: usize) -> String {
    format!("bytes={}", vec![spec; times].join(","))
}

#[sqlx::test]
async fn a_thousand_ranges_are_one_full_200(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let file = cdn.file("d1", b"0123456789".repeat(200)).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let rendered = cdn
        .get(&format!("/images/p1/d1/{}?w=4", image.file), &[])
        .await;
    let distinct: Vec<String> = (0..1000).map(|n| format!("{n}-{n}")).collect();
    let headers = [
        ranges("0-0", 1000),
        ranges("0-", 1000),
        ranges("-1", 1000),
        format!("bytes={}", distinct.join(",")),
    ];
    let targets = [
        (format!("/files/p1/d1/{}", file.file), &file.bytes[..]),
        (format!("/images/p1/d1/{}", image.file), &image.bytes[..]),
        (
            format!("/images/p1/d1/{}?w=4", image.file),
            &rendered.body[..],
        ),
    ];
    for (path, whole) in &targets {
        for range in &headers {
            let before = cdn.assets.counters().blob_reads;
            let response = cdn.get(path, &[("range", range.as_str())]).await;
            assert_eq!(response.status, 200, "{path} {range:.20}");
            assert_eq!(response.body.as_ref(), *whole, "{path} {range:.20}");
            assert_eq!(header(&response, "content-range"), None, "{path}");
            let content_type = header(&response, "content-type").unwrap();
            assert!(!content_type.starts_with("multipart/"), "{content_type}");
            let reads = cdn.assets.counters().blob_reads - before;
            assert!(reads <= 1, "{path}: {reads} blob reads for one request");
        }
    }
}

#[sqlx::test]
async fn a_thousand_unsatisfiable_ranges_read_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    let file = cdn.file("d1", b"0123456789".to_vec()).await;
    let path = format!("/files/p1/d1/{}", file.file);
    let range = ranges("999-", 1000);
    let response = cdn.get(&path, &[("range", range.as_str())]).await;
    assert_eq!(response.status, 416);
    assert_eq!(header(&response, "content-range"), Some("bytes */10"));
    assert!(response.body.is_empty());
    assert_eq!(cdn.assets.counters().blob_reads, 0);
}

#[sqlx::test]
async fn one_bad_spec_among_many_ignores_the_header(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    let file = cdn.file("d1", b"0123456789".to_vec()).await;
    let path = format!("/files/p1/d1/{}", file.file);
    let range = format!("{},x-y", ranges("0-0", 999));
    let response = cdn.get(&path, &[("range", range.as_str())]).await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body.as_ref(), file.bytes.as_slice());
}

/// Single specs at the edges, and a header near 64 KiB: (`Range`, status).
#[sqlx::test]
async fn edge_specs_read_at_most_once(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let file = cdn.file("d1", b"0123456789".to_vec()).await;
    let path = format!("/files/p1/d1/{}", file.file);
    let cases = [
        // Past `u64`: saturates, so it is the whole body as one range.
        ("bytes=0-18446744073709551616".to_owned(), 206),
        ("bytes=18446744073709551616-".to_owned(), 416),
        ("bytes=-0".to_owned(), 416),
        (ranges("0-0", 16_000), 200),
    ];
    for (range, status) in &cases {
        let before = cdn.assets.counters().blob_reads;
        let response = cdn.get(&path, &[("range", range.as_str())]).await;
        assert_eq!(response.status, *status, "{range:.40}");
        if *status != 416 {
            assert_eq!(response.body.as_ref(), file.bytes.as_slice(), "{range:.40}");
        }
        let reads = cdn.assets.counters().blob_reads - before;
        assert!(reads <= 1, "{range:.40}: {reads} reads");
    }
}
