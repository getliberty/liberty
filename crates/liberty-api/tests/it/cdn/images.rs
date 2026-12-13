//! The image CDN routes (`/images/{project}/{dataset}/{file}`).

use std::time::Duration;

use liberty_core::{AclMode, Limits};
use liberty_image::compat::CompatPolicy;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{Cdn, Setup, dataset, header, png};
use crate::data::lake::store;

#[sqlx::test]
async fn image_original_is_served_byte_identical(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let response = cdn.get(&format!("/images/p1/d1/{}", image.file), &[]).await;
    assert_eq!(response.status, 200);
    assert_eq!(header(&response, "content-type").unwrap(), "image/png");
    assert_eq!(response.body.as_ref(), image.bytes.as_slice());
}

#[sqlx::test]
async fn image_transform_w_h_fit_crop_auto_format(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}?w=4&h=4&fit=crop&auto=format", image.file);
    let response = cdn.get(&path, &[("accept", "image/webp,*/*")]).await;
    assert_eq!(response.status, 200);
    assert_eq!(header(&response, "content-type").unwrap(), "image/webp");
    assert!(
        header(&response, "vary")
            .unwrap()
            .to_ascii_lowercase()
            .contains("accept")
    );
    let decoded = image::load_from_memory(&response.body).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (4, 4));
}

#[sqlx::test]
async fn fm_json_needs_no_decode(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let response = cdn
        .get(&format!("/images/p1/d1/{}?fm=json", image.file), &[])
        .await;
    assert_eq!(response.status, 200);
    assert!(
        header(&response, "content-type")
            .unwrap()
            .starts_with("application/json")
    );
    let json: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(json["PixelWidth"], 8, "{json}");
    assert_eq!(json["PixelHeight"], 6, "{json}");
    let counters = cdn.assets.counters();
    assert_eq!((counters.blob_reads, counters.cache.renders), (0, 0));
}

#[sqlx::test]
async fn fm_json_of_an_svg_reports_its_size(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"/>"#;
    let image = cdn.image("d1", svg.to_vec()).await;
    let response = cdn
        .get(&format!("/images/p1/d1/{}?fm=json", image.file), &[])
        .await;
    assert_eq!(response.status, 200);
    let json: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(json["PixelWidth"], 40, "{json}");
    assert_eq!(json["PixelHeight"], 30, "{json}");
}

/// Probes stored before SVG sizing (f23e5c40) say 0 × 0 and are never
/// rewritten: serving sizes such an SVG from its first bytes.
#[sqlx::test]
async fn an_svg_stored_without_its_size_is_sized_when_served(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw: PgPool = pool.clone().connect_lazy_with(connect.clone());
    let cdn = Cdn::new(pool, &connect).await;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"/>"#;
    let image = cdn.image("d1", svg.to_vec()).await;
    sqlx::query(
        r#"UPDATE asset_blobs SET probe = (probe::jsonb || '{"width":0,"height":0}')::json"#,
    )
    .execute(&raw)
    .await
    .unwrap();
    let response = cdn
        .get(&format!("/images/p1/d1/{}?fm=json", image.file), &[])
        .await;
    assert_eq!(response.status, 200);
    let json: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(
        (&json["PixelWidth"], &json["PixelHeight"]),
        (&40.into(), &30.into()),
        "{json}"
    );
}

#[sqlx::test]
async fn vanity_name_is_ignored_for_lookup(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}/my%20holiday.png", image.file);
    let response = cdn.get(&path, &[]).await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body.as_ref(), image.bytes.as_slice());
}

#[sqlx::test]
async fn unknown_hash_is_404(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    cdn.image("d1", png(8, 6)).await;
    let unknown = format!("/images/p1/d1/{}-8x6.png", "ab".repeat(20));
    assert_eq!(cdn.get(&unknown, &[]).await.status, 404);
    assert_eq!(
        cdn.get("/images/p1/d1/not-a-hash.png", &[]).await.status,
        404
    );
    assert_eq!(
        cdn.get(&format!("/images/p1/nope/{}-8x6.png", "ab".repeat(20)), &[])
            .await
            .status,
        404
    );
    // An invalid dataset name is 400, as on every `{dataset}` route.
    let invalid = format!("/images/p1/Bad!/{}-8x6.png", "ab".repeat(20));
    assert_eq!(cdn.get(&invalid, &[]).await.status, 400);
}

/// A path `CdnPath` refuses answers as the `{dataset}` extractor decides
/// first (today's answers; the reference's are not recorded yet).
#[sqlx::test]
async fn a_refused_path_answers_the_dataset_check_first(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    let file = format!("{}-8x6.png", "ab".repeat(20));
    // A valid dataset, percent-encoded: no asset path, so 404.
    let encoded = cdn.get(&format!("/images/p1/%61bc/{file}"), &[]).await;
    assert_eq!(encoded.status, 404);
    // An invalid dataset wins over a path with too many segments.
    let both = cdn.get(&format!("/images/p1/Bad!/{file}/a/b"), &[]).await;
    assert_eq!(both.status, 400);
    // A dataset that is not UTF-8 keeps the extractor's message.
    let bytes = cdn.get(&format!("/images/p1/%FF/{file}"), &[]).await;
    assert_eq!(bytes.status, 400);
    let message = bytes.json()["error"]["description"].clone();
    assert!(
        message
            .as_str()
            .is_some_and(|text| text.starts_with("invalid UTF-8 in the {dataset} path segment")),
        "{message}"
    );
}

#[sqlx::test]
async fn blob_of_another_dataset_is_404(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    dataset(&cdn.store, "d2", AclMode::Public).await;
    let image = cdn.image("d1", png(8, 6)).await;
    // The blob is stored and `p1` claims it, but `d2` has no document for it.
    let response = cdn.get(&format!("/images/p1/d2/{}", image.file), &[]).await;
    assert_eq!(response.status, 404);
}

#[sqlx::test]
async fn deleted_asset_document_is_404_within_index_ttl(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let ttl = Duration::from_millis(300);
    let mut limits = Limits::DEFAULT;
    limits.assets.asset_index_ttl = ttl;
    let raw: PgPool = pool.clone().connect_lazy_with(connect.clone());
    let setup = Setup {
        limits,
        ..Setup::default()
    };
    let cdn = Cdn::with(store(pool, &connect, &[]).await, setup).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}", image.file);
    assert_eq!(cdn.get(&path, &[]).await.status, 200);
    sqlx::query("DELETE FROM documents WHERE id = $1")
        .bind(&image.id)
        .execute(&raw)
        .await
        .unwrap();
    tokio::time::sleep(ttl + Duration::from_millis(50)).await;
    assert_eq!(cdn.get(&path, &[]).await.status, 404);
}

#[sqlx::test]
async fn warm_request_runs_zero_sql_and_zero_blob_calls(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}?w=4", image.file);
    let cold = cdn.get(&path, &[]).await;
    assert_eq!(cold.status, 200);
    let before = cdn.assets.counters();
    let warm = cdn.get(&path, &[]).await;
    assert_eq!(warm.body, cold.body);
    let after = cdn.assets.counters();
    assert_eq!(after.lookups, before.lookups, "a warm request runs no SQL");
    assert_eq!(after.blob_reads, before.blob_reads, "nor reads the blob");
    assert_eq!(after.cache.renders, before.cache.renders, "nor decodes");
    assert_eq!(
        after.cache.derived_hits, before.cache.derived_hits,
        "nor reads L2"
    );
    assert_eq!(after.cache.memory_hits, before.cache.memory_hits + 1);
}

#[sqlx::test]
async fn invalid_param_follows_compat_policy(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lenient = Cdn::new(pool.clone(), &connect).await;
    let image = lenient.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}?w=abc", image.file);
    let response = lenient.get(&path, &[]).await;
    assert_eq!(response.status, 200, "lenient: `w=abc` is ignored");
    assert_eq!(response.body.as_ref(), image.bytes.as_slice());

    let setup = Setup {
        compat: CompatPolicy::strict(),
        ..Setup::default()
    };
    let strict = Cdn::with(lenient.store.clone(), setup).await;
    let response = strict.get(&path, &[]).await;
    assert_eq!(response.status, 400, "strict: `w=abc` is refused");
}

/// Oracle fixture `cdn-focal-point`: the hosted CDN answers 400 with a Boom
/// body for a focal point outside 0..1 (with or without `fit=crop`), and
/// serves the boundary values.
#[sqlx::test]
async fn focal_point_out_of_range_is_the_hosted_400(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    for query in [
        "fp-x=10&fp-y=20&w=100&h=80",
        "fp-x=10&fp-y=20&w=100&h=80&fit=crop&crop=focalpoint",
    ] {
        let response = cdn
            .get(&format!("/images/p1/d1/{}?{query}", image.file), &[])
            .await;
        assert_eq!(response.status, 400, "{query}");
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "statusCode": 400,
                "error": "Bad Request",
                "message": "Parameter \"fp-x\" must be between 0 and 1"
            }),
            "{query}"
        );
    }
    let only_y = cdn
        .get(&format!("/images/p1/d1/{}?fp-y=2", image.file), &[])
        .await;
    let body: serde_json::Value = serde_json::from_slice(&only_y.body).unwrap();
    assert_eq!(
        body["message"],
        "Parameter \"fp-y\" must be between 0 and 1"
    );
    let edge = cdn
        .get(
            &format!("/images/p1/d1/{}?fp-x=1&fp-y=1&w=4", image.file),
            &[],
        )
        .await;
    assert_eq!(edge.status, 200, "the boundary is served");
}

#[sqlx::test]
async fn plan_errors_are_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}?rect=100,100,10,10", image.file);
    let response = cdn.get(&path, &[]).await;
    assert_eq!(response.status, 400);
    let body = String::from_utf8_lossy(&response.body);
    assert!(body.contains("outside"), "the plan's reason: {body}");
}
