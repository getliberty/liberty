//! M5 release and variant action refusals over HTTP (M5-F1): mixing rules,
//! API-version gates, and invalid release/variant payloads rejected as 400
//! `httpBadRequest` at their action index before hitting the store's 501.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{act_at, assert_refused};
use crate::data::lake::{ADMIN, server, store};

fn create_draft() -> Value {
    json!({"actionType": "sanity.action.document.create", "publishedId": "a",
        "attributes": {"_id": "drafts.a", "_type": "t"}, "ifExists": "fail"})
}

fn variant_def() -> Value {
    json!({"actionType": "sanity.action.variant.definition.create", "variantId": "Ab12cd34"})
}

#[sqlx::test]
async fn document_and_variant_actions_cannot_be_mixed_in_either_order(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    for mixed in [
        json!({"actions": [create_draft(), variant_def()]}),
        json!({"actions": [variant_def(), create_draft()]}),
    ] {
        let (status, answer) = act_at(&server, "2025-08-18", &mixed, &[ADMIN]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{mixed}: {answer}");
        assert_refused(&answer, "httpBadRequest", 1);
    }
}

#[sqlx::test]
async fn release_actions_before_2025_02_19_are_refused_at_index_zero(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let body = json!({"actions": [
        {"actionType": "sanity.action.release.create", "releaseId": "r1"}
    ]});
    let (status, answer) = act_at(&server, "2025-02-18", &body, &[ADMIN]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "httpBadRequest", 0);
}

#[sqlx::test]
async fn invalid_release_payloads_are_400_at_their_index_before_store_501(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let ok_create = json!({"actionType": "sanity.action.release.create", "releaseId": "r1"});
    let cases = [
        json!({"actionType": "sanity.action.release.schedule", "releaseId": "r1",
            "publishAt": "not-a-timestamp"}),
        json!({"actionType": "sanity.action.release.import", "releaseId": "r1",
            "ifExists": "fail"}),
        json!({"actionType": "sanity.action.release.import", "releaseId": "r1",
            "attributes": {"_id": "_.releases.r1", "_type": "system.release"},
            "document": {"_id": "_.releases.r1", "_type": "system.release"},
            "ifExists": "fail"}),
    ];
    for bad in cases {
        let body = json!({"actions": [ok_create, bad]});
        let (status, answer) = act_at(&server, "2025-08-18", &body, &[ADMIN]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_refused(&answer, "httpBadRequest", 1);
    }
}

#[sqlx::test]
async fn invalid_variant_payloads_are_400_at_their_index_before_store_501(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let cases = [
        json!({"actionType": "sanity.action.variant.definition.create", "variantId": "Ab12cd34",
            "conditions": {"_reserved": "v"}}),
        json!({"actionType": "sanity.action.document.variant.publish",
            "publishedId": "a", "variantId": "Ab12cd34", "bundleId": "published"}),
        json!({"actionType": "sanity.action.document.variant.create",
            "publishedId": "a", "variantId": "Ab12cd34",
            "document": {"_type": "post"}, "baseId": "a"}),
        json!({"actionType": "sanity.action.document.variant.create",
            "publishedId": "a", "variantId": "Ab12cd34"}),
    ];
    for bad in cases {
        let body = json!({"actions": [variant_def(), bad]});
        let (status, answer) = act_at(&server, "2025-08-18", &body, &[ADMIN]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_refused(&answer, "httpBadRequest", 1);
    }
}
