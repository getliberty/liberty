//! `document.variant.{edit,publish,unpublish,delete}` HTTP lifecycle tests.

use http::StatusCode;
use liberty_mutate::VariantBundle;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{ok_actions, post, var_doc_id};
use crate::data::actions::support::{assert_refused, doc};
use crate::data::lake::{server, store};

#[sqlx::test]
async fn document_variant_edit_publish_unpublish_delete_lifecycle(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let base_doc = r#"{"_id":"item-1","_type":"item","title":"Base"}"#;
    let server = server(store(pool, &connect, &[base_doc]).await).await;
    let pub_var_id = var_doc_id("item-1", "var-b", &VariantBundle::Published);
    let draft_var_id = var_doc_id("item-1", "var-b", &VariantBundle::Drafts);
    let rel_var_id = var_doc_id(
        "item-1",
        "var-b",
        &VariantBundle::Release("r1".parse().unwrap()),
    );

    ok_actions(
        &server,
        "t0",
        json!([{"actionType": "sanity.action.variant.definition.create", "variantId": "var-b"}]),
    )
    .await;

    // `document.variant.edit` seeds missing draft variant from base published doc and patches it.
    ok_actions(
        &server,
        "t-edit-1",
        json!([{
            "actionType": "sanity.action.document.variant.edit",
            "publishedId": "item-1",
            "variantId": "var-b",
            "bundleId": "drafts",
            "patch": {"set": {"title": "Var B draft"}}
        }]),
    )
    .await;
    assert_eq!(doc(&server, &draft_var_id).await["title"], "Var B draft");

    // `document.variant.edit` honors `patch.ifRevisionID` (wrong -> 409, right -> 200)
    // and rejects immutable `_system` paths or target keys in `patch` -> 400.
    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.document.variant.edit",
            "publishedId": "item-1",
            "variantId": "var-b",
            "bundleId": "drafts",
            "patch": {"ifRevisionID": "wrong", "set": {"title": "Nope"}}
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_refused(&answer, "documentRevisionIDDoesNotMatchError", 0);

    for bad_patch in [
        json!({"set": {"_system.scopeId": "forged"}}),
        json!({"id": "item-1", "set": {"title": "Nope"}}),
    ] {
        let (status, answer) = post(
            &server,
            &json!({"actions": [{
                "actionType": "sanity.action.document.variant.edit",
                "publishedId": "item-1",
                "variantId": "var-b",
                "bundleId": "drafts",
                "patch": bad_patch
            }]}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_refused(&answer, "httpBadRequest", 0);
    }

    ok_actions(
        &server,
        "t-edit-2",
        json!([{
            "actionType": "sanity.action.document.variant.edit",
            "publishedId": "item-1",
            "variantId": "var-b",
            "bundleId": "drafts",
            "patch": {"ifRevisionID": "t-edit-1", "set": {"title": "Var B draft v2"}}
        }]),
    )
    .await;
    assert_eq!(doc(&server, &draft_var_id).await["title"], "Var B draft v2");

    // `document.variant.publish`: rejects `ifSourceRevisionId` (400 httpBadRequest),
    // enforces `ifVersionRevisionId`, moves draft -> published variant without touching base.
    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.document.variant.publish",
            "publishedId": "item-1",
            "variantId": "var-b",
            "bundleId": "drafts",
            "ifSourceRevisionId": "t-edit-2"
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"]["type"], "httpBadRequest", "{answer}");

    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.document.variant.publish",
            "publishedId": "item-1",
            "variantId": "var-b",
            "bundleId": "drafts",
            "ifVersionRevisionId": "stale"
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_refused(&answer, "documentRevisionIDDoesNotMatchError", 0);

    ok_actions(
        &server,
        "t-pub-1",
        json!([{
            "actionType": "sanity.action.document.variant.publish",
            "publishedId": "item-1",
            "variantId": "var-b",
            "bundleId": "drafts",
            "ifVersionRevisionId": "t-edit-2"
        }]),
    )
    .await;
    assert_eq!(doc(&server, &draft_var_id).await, Value::Null);
    assert_eq!(doc(&server, &pub_var_id).await["title"], "Var B draft v2");
    assert_eq!(doc(&server, "item-1").await["title"], "Base");

    // Soft unpublish into release `r1` marks `_system.delete: true` and keeps published variant.
    ok_actions(
        &server,
        "t-unpub-rel",
        json!([{
            "actionType": "sanity.action.document.variant.unpublish",
            "publishedId": "item-1",
            "variantId": "var-b",
            "bundleId": "r1"
        }]),
    )
    .await;
    let rel_var = doc(&server, &rel_var_id).await;
    assert_eq!(rel_var["_system"]["delete"], true);
    assert_eq!(rel_var["_system"]["bundleId"], "r1");
    assert_eq!(rel_var["_system"]["release"]["_ref"], "_.releases.r1");
    assert_ne!(doc(&server, &pub_var_id).await, Value::Null);

    // Unpublish with `bundleId: "drafts"` -> 400 httpBadRequest.
    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.document.variant.unpublish",
            "publishedId": "item-1",
            "variantId": "var-b",
            "bundleId": "drafts"
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_refused(&answer, "httpBadRequest", 0);

    // Hard unpublish (`bundleId` omitted) removes published variant and recreates draft variant.
    ok_actions(
        &server,
        "t-unpub-hard",
        json!([{
            "actionType": "sanity.action.document.variant.unpublish",
            "publishedId": "item-1",
            "variantId": "var-b"
        }]),
    )
    .await;
    assert_eq!(doc(&server, &pub_var_id).await, Value::Null);
    assert_eq!(doc(&server, &draft_var_id).await["title"], "Var B draft v2");

    // Delete draft variant with `purge: true` and release variant with `purge: false`.
    ok_actions(
        &server,
        "t-del-draft",
        json!([{
            "actionType": "sanity.action.document.variant.delete",
            "publishedId": "item-1",
            "variantId": "var-b",
            "bundleId": "drafts",
            "purge": true
        }]),
    )
    .await;
    assert_eq!(doc(&server, &draft_var_id).await, Value::Null);
    assert_ne!(doc(&server, &rel_var_id).await, Value::Null);

    ok_actions(
        &server,
        "t-del-rel",
        json!([{
            "actionType": "sanity.action.document.variant.delete",
            "publishedId": "item-1",
            "variantId": "var-b",
            "bundleId": "r1",
            "purge": false
        }]),
    )
    .await;
    assert_eq!(doc(&server, &rel_var_id).await, Value::Null);
    assert_eq!(doc(&server, "item-1").await["title"], "Base");

    // Deleting a missing variant doc -> 404 "was not found".
    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.document.variant.delete",
            "publishedId": "item-1",
            "variantId": "var-b",
            "bundleId": "drafts"
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    assert_refused(&answer, "documentNotFoundError", 0);
}
