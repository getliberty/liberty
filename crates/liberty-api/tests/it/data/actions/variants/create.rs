//! `document.variant.create` (Form A body, Form B copy, server-managed `_system`).

use http::StatusCode;
use liberty_mutate::VariantBundle;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{assert_item_not_found, ok_actions, post, var_doc_id};
use crate::data::actions::support::{assert_refused, doc};
use crate::data::lake::{server, store};

#[sqlx::test]
async fn document_variant_create_both_forms_and_server_system(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let base_doc = r#"{"_id":"item-1","_type":"item","title":"Base"}"#;
    let server = server(store(pool, &connect, &[base_doc]).await).await;

    // Creating a variant document for a missing definition -> 404 "was not found".
    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.document.variant.create",
            "publishedId": "item-1",
            "variantId": "var-a",
            "document": {"_type": "item", "title": "Var A"}
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    assert_refused(&answer, "documentNotFoundError", 0);
    assert_item_not_found(&answer);

    ok_actions(
        &server,
        "t-vdef",
        json!([{"actionType": "sanity.action.variant.definition.create", "variantId": "var-a"}]),
    )
    .await;

    // Form A (`document`): server ignores client `_system`, writes opaque `scopeId` and `_system`.
    ok_actions(
        &server,
        "t-form-a",
        json!([{
            "actionType": "sanity.action.document.variant.create",
            "publishedId": "item-1",
            "variantId": "var-a",
            "document": {
                "_id": "spoofed",
                "_type": "item",
                "title": "Var A published",
                "_system": {"scopeId": "client-forged", "variants": []}
            }
        }]),
    )
    .await;
    let pub_var_id = var_doc_id("item-1", "var-a", &VariantBundle::Published);
    let draft_var_id = var_doc_id("item-1", "var-a", &VariantBundle::Drafts);
    let pub_var = doc(&server, &pub_var_id).await;
    assert_eq!(pub_var["_id"], pub_var_id);
    assert_eq!(pub_var["title"], "Var A published");
    assert_eq!(pub_var["_system"]["group"]["_ref"], "item-1");
    assert_eq!(pub_var["_system"]["group"]["_weak"], true);
    assert_eq!(
        pub_var["_system"]["variants"][0]["_ref"],
        "_.variants.var-a"
    );
    assert_eq!(pub_var["_system"]["draft"]["_ref"], draft_var_id);
    assert_ne!(pub_var["_system"]["scopeId"], "client-forged");
    assert!(pub_var["_system"].get("bundleId").is_none());

    // Form B (`baseId` + `ifBaseRevisionId`): wrong rev -> 409; matching rev -> 200.
    let base_rev = doc(&server, "item-1").await["_rev"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.document.variant.create",
            "publishedId": "item-1",
            "variantId": "var-a",
            "bundleId": "drafts",
            "baseId": "item-1",
            "ifBaseRevisionId": "wrong"
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_refused(&answer, "documentRevisionIDDoesNotMatchError", 0);

    ok_actions(
        &server,
        "t-form-b",
        json!([{
            "actionType": "sanity.action.document.variant.create",
            "publishedId": "item-1",
            "variantId": "var-a",
            "bundleId": "drafts",
            "baseId": "item-1",
            "ifBaseRevisionId": base_rev
        }]),
    )
    .await;
    let draft_var = doc(&server, &draft_var_id).await;
    assert_eq!(draft_var["title"], "Base");
    assert_eq!(draft_var["_system"]["bundleId"], "drafts");
    assert_eq!(
        draft_var["_system"]["variants"][0]["_ref"],
        "_.variants.var-a"
    );

    // Duplicate create -> 409 documentAlreadyExistsError.
    let (status, answer) = post(
        &server,
        &json!({"actions": [{
            "actionType": "sanity.action.document.variant.create",
            "publishedId": "item-1",
            "variantId": "var-a",
            "bundleId": "drafts",
            "document": {"_type": "item"}
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_refused(&answer, "documentAlreadyExistsError", 0);
}
