//! Variant request options (`dryRun`, `transactionId`,
//! `skipCrossDatasetReferenceValidation`) and `sanity::partOfVariant` queries.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{post, query_raw};
use crate::data::actions::support::doc;
use crate::data::lake::{server, store};

#[sqlx::test]
async fn request_options_and_part_of_variant_queries(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;

    // `dryRun: true` validates and returns `{transactionId}` without persisting.
    let (status, answer) = post(
        &server,
        &json!({
            "transactionId": "t-dry",
            "dryRun": true,
            "skipCrossDatasetReferenceValidation": true,
            "actions": [{
                "actionType": "sanity.action.variant.definition.create",
                "variantId": "var-one",
                "conditions": {"zone": "west"},
                "priority": 3,
                "metadata": {"title": "Zone West"}
            }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer, json!({"transactionId": "t-dry"}));
    assert_eq!(doc(&server, "_.variants.var-one").await, Value::Null);

    // Multi-action batch creates definitions + both published & draft variants of `entry-1`.
    let batch = json!({
        "transactionId": "t-batch",
        "skipCrossDatasetReferenceValidation": true,
        "actions": [
            {
                "actionType": "sanity.action.variant.definition.create",
                "variantId": "var-one",
                "conditions": {"zone": "west"},
                "priority": 3,
                "metadata": {"title": "Zone West"}
            },
            {
                "actionType": "sanity.action.variant.definition.create",
                "variantId": "var-two",
                "conditions": {"zone": "east"}
            },
            {
                "actionType": "sanity.action.document.variant.create",
                "publishedId": "entry-1",
                "variantId": "var-one",
                "document": {"_type": "entry", "title": "West pub"}
            },
            {
                "actionType": "sanity.action.document.variant.create",
                "publishedId": "entry-1",
                "variantId": "var-one",
                "bundleId": "drafts",
                "document": {"_type": "entry", "title": "West draft"}
            }
        ]
    });
    let (status, answer) = post(&server, &batch).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer, json!({"transactionId": "t-batch"}));

    // Reusing `transactionId` -> 409 transactionAlreadyExistsError.
    let (status, answer) = post(&server, &batch).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(
        answer["error"]["type"], "transactionAlreadyExistsError",
        "{answer}"
    );

    // Variant definitions listing query at `perspective=raw`.
    let defs_q = r#"*[_type=="system.variant" && _id in path("_.variants.*")]{..., "priority": coalesce(priority, 0)} | order(_createdAt desc)"#;
    let (status, body) = query_raw(&server, defs_q, "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let defs = body["result"].as_array().unwrap();
    assert_eq!(defs.len(), 2, "{body}");

    // Variant document counts query using `sanity::partOfVariant` at `perspective=raw`.
    // Both published and draft variants of `entry-1` belong to group `entry-1`, so unique count = 1.
    // `variant` / `variantCondition` query params are accepted per OQ-R4 (deferred delivery overlay).
    let counts_q = r#"{"_.variants.var-one": count(array::unique(*[sanity::partOfVariant("var-one")]._system.group._ref)), "_.variants.var-two": count(array::unique(*[sanity::partOfVariant("var-two")]._system.group._ref))}"#;
    let (status, body) = query_raw(
        &server,
        counts_q,
        "&variant=var-one&variantCondition=zone:west",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["result"],
        json!({"_.variants.var-one": 1, "_.variants.var-two": 0})
    );
}
