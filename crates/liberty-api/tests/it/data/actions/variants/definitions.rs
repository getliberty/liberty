//! API version gating and `variant.definition.{create,edit,delete}` HTTP tests.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{assert_item_not_found, ok_actions, post};
use crate::data::actions::support::{act_at, assert_refused, doc};
use crate::data::lake::{ADMIN, server, store};

#[sqlx::test]
async fn variant_actions_before_2025_08_18_are_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let actions = [
        json!({"actionType": "sanity.action.variant.definition.create", "variantId": "v1"}),
        json!({"actionType": "sanity.action.variant.definition.edit", "variantId": "v1",
            "patch": {"set": {"priority": 1}}}),
        json!({"actionType": "sanity.action.variant.definition.delete", "variantId": "v1"}),
        json!({"actionType": "sanity.action.document.variant.create", "publishedId": "a",
            "variantId": "v1", "document": {"_type": "item"}}),
        json!({"actionType": "sanity.action.document.variant.edit", "publishedId": "a",
            "variantId": "v1", "patch": {"set": {"title": "x"}}}),
        json!({"actionType": "sanity.action.document.variant.publish", "publishedId": "a",
            "variantId": "v1", "bundleId": "drafts"}),
        json!({"actionType": "sanity.action.document.variant.unpublish", "publishedId": "a",
            "variantId": "v1"}),
        json!({"actionType": "sanity.action.document.variant.delete", "publishedId": "a",
            "variantId": "v1"}),
    ];
    for action in actions {
        let body = json!({"actions": [action]});
        let (status, answer) = act_at(&server, "2025-08-17", &body, &[ADMIN]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_refused(&answer, "httpBadRequest", 0);
    }
}

#[sqlx::test]
async fn definition_create_edit_delete_and_error_statuses(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;

    // Create with defaults (omitted conditions, priority, metadata).
    ok_actions(
        &server,
        "t-def-min",
        json!([{"actionType": "sanity.action.variant.definition.create", "variantId": "bare"}]),
    )
    .await;
    let bare = doc(&server, "_.variants.bare").await;
    assert_eq!(bare["_type"], "system.variant");
    assert_eq!(bare["name"], "bare");
    assert_eq!(bare["conditions"], json!({}));
    assert_eq!(bare["priority"], 0);
    assert!(bare.get("metadata").is_none());

    // Create with explicit conditions, priority, metadata.
    ok_actions(
        &server,
        "t-def-1",
        json!([{
            "actionType": "sanity.action.variant.definition.create",
            "variantId": "tier-a",
            "conditions": {"segment": "gold"},
            "priority": 10,
            "metadata": {"title": "Segment A"}
        }]),
    )
    .await;
    let def = doc(&server, "_.variants.tier-a").await;
    assert_eq!(def["conditions"], json!({"segment": "gold"}));
    assert_eq!(def["priority"], 10);
    assert_eq!(def["metadata"]["title"], "Segment A");

    // Duplicate create -> 409 documentAlreadyExistsError.
    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.variant.definition.create",
            "variantId": "tier-a"
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_refused(&answer, "documentAlreadyExistsError", 0);

    // Invalid condition keys / empty value / non-object metadata -> 400 httpBadRequest.
    for bad in [
        json!({"actionType": "sanity.action.variant.definition.create", "variantId": "bad1",
            "conditions": {"$reserved": "x"}}),
        json!({"actionType": "sanity.action.variant.definition.create", "variantId": "bad2",
            "conditions": {"Upper": "x"}}),
        json!({"actionType": "sanity.action.variant.definition.create", "variantId": "bad3",
            "conditions": {"ok": ""}}),
        json!({"actionType": "sanity.action.variant.definition.create", "variantId": "bad4",
            "metadata": "not-an-object"}),
    ] {
        let (status, answer) = post(&server, &json!({"actions": [bad]})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {answer}");
        assert_refused(&answer, "httpBadRequest", 0);
    }

    // Edit: wrong action ifRevisionId or patch.ifRevisionID -> 409; immutable field -> 400.
    for stale_edit in [
        json!({
            "actionType": "sanity.action.variant.definition.edit",
            "variantId": "tier-a",
            "ifRevisionId": "stale",
            "patch": {"set": {"priority": 20}}
        }),
        json!({
            "actionType": "sanity.action.variant.definition.edit",
            "variantId": "tier-a",
            "patch": {"ifRevisionID": "stale", "set": {"priority": 20}}
        }),
    ] {
        let (status, answer) = post(&server, &json!({"actions": [stale_edit]})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_refused(&answer, "documentRevisionIDDoesNotMatchError", 0);
    }

    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.variant.definition.edit",
            "variantId": "tier-a",
            "patch": {"set": {"name": "renamed"}}
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "httpBadRequest", 0);

    // Edit with matching ifRevisionId updates conditions/priority and unsets metadata.
    ok_actions(
        &server,
        "t-def-2",
        json!([{
            "actionType": "sanity.action.variant.definition.edit",
            "variantId": "tier-a",
            "ifRevisionId": "t-def-1",
            "patch": {
                "set": {"conditions": {"segment": "gold", "zone": "west"}, "priority": 25},
                "unset": ["metadata"]
            }
        }]),
    )
    .await;
    let edited = doc(&server, "_.variants.tier-a").await;
    assert_eq!(edited["priority"], 25);
    assert_eq!(
        edited["conditions"],
        json!({"segment": "gold", "zone": "west"})
    );
    assert!(edited.get("metadata").is_none());

    // Delete: wrong ifRevisionId -> 409; matching -> 200; missing -> 404 "was not found".
    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.variant.definition.delete",
            "variantId": "tier-a",
            "ifRevisionId": "stale"
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_refused(&answer, "documentRevisionIDDoesNotMatchError", 0);

    ok_actions(
        &server,
        "t-def-3",
        json!([{
            "actionType": "sanity.action.variant.definition.delete",
            "variantId": "tier-a",
            "ifRevisionId": "t-def-2"
        }]),
    )
    .await;
    assert_eq!(doc(&server, "_.variants.tier-a").await, Value::Null);

    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.variant.definition.delete",
            "variantId": "tier-a"
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    assert_refused(&answer, "documentNotFoundError", 0);
    assert_item_not_found(&answer);
}
